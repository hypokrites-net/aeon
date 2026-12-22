// SPDX-License-Identifier: BSD-3-Clause
//! Agent identities for the live monitor, session readers and quota ledger.
//! The roster is Aeon's own registry (registry.rs); nothing is read from planning.
use crate::{
    Agent as Process,
    sessions::{self, Quota, SessionAdapter},
};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    env,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, LazyLock},
    time::{Duration, Instant, SystemTime},
};

pub mod registry;
mod report;
pub(crate) mod usage;
pub use report::RunReport;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Billing {
    Quota,
    Metered,
}

pub trait Platform: Sync {
    fn name(&self) -> &str;
    fn billing(&self) -> Billing;
    fn price_source(&self) -> &str;
    fn icon(&self) -> &str;
}

struct Provider(&'static str, Billing, &'static str, &'static str);

impl Platform for Provider {
    fn name(&self) -> &str {
        self.0
    }
    fn billing(&self) -> Billing {
        self.1
    }
    fn price_source(&self) -> &str {
        self.2
    }
    fn icon(&self) -> &str {
        self.3
    }
}

const OPENAI: Provider = Provider(
    "OpenAI",
    Billing::Quota,
    "Codex session rate_limits",
    "openai",
);
const ANTHROPIC: Provider = Provider("Anthropic", Billing::Quota, "Claude get_usage", "anthropic");
const XAI: Provider = Provider("xAI", Billing::Quota, "Grok CLI billing", "xai");
const GOOGLE: Provider = Provider(
    "Google",
    Billing::Quota,
    "Antigravity quota probes",
    "google",
);
const ROUTER: Provider = Provider(
    "OpenRouter",
    Billing::Metered,
    "OpenRouter generation cost",
    "openrouter",
);

pub trait Agent: Sync + std::fmt::Debug {
    fn name(&self) -> &str;
    fn platform(&self) -> &dyn Platform;
    fn models(&self) -> &[String];
    fn default_model(&self) -> Option<&str>;
    fn default_effort(&self) -> Option<&str>;
    fn home(&self) -> io::Result<PathBuf>;
    fn session_adapter(&self) -> &dyn SessionAdapter;
    fn quota(&self, home: &Path) -> io::Result<Vec<Quota>>;
    fn quota_error(&self, text: &str, exit: i32, run_id: &str) -> Option<QuotaError>;
    fn capabilities(&self) -> &[String];
    fn requires_ok(&self, need: &str) -> bool;
    fn parse_report(&self, text: &str) -> Option<RunReport>;
}

// Only client bindings live here. The roster supplies the model and capability data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Client {
    Codex,
    Claude,
    Grok,
    GeminiAg,
    GeminiGpt,
    GeminiCli,
    DeepSeek,
    Aider,
}

use Client::*;

// Canonical identity, reader, legacy sessions --agent switch, live process.
const CLIENTS: &[(&str, Client, Option<&str>, Option<Process>)] = &[
    ("Codex", Codex, Some("codex"), Some(Process::Codex)),
    ("Claude", Claude, Some("claude"), Some(Process::ClaudeCode)),
    ("Grok", Grok, Some("grok"), Some(Process::Grok)),
    (
        "Gemini-AG",
        GeminiAg,
        Some("gemini-ag"),
        Some(Process::GeminiAg),
    ),
    ("Gemini-GPT", GeminiGpt, None, None),
    (
        "Gemini-CLI",
        GeminiCli,
        Some("gemini-cli"),
        Some(Process::GeminiCli),
    ),
    ("DeepSeek-OR", DeepSeek, Some("deepseek"), None),
    ("OpenRouter", Aider, None, None),
];

#[derive(Default, Debug, Deserialize)]
#[serde(default)]
struct ModelEntry {
    host: String,
    models: Vec<String>,
    default: Option<String>,
    default_effort: Option<String>,
}

#[derive(Default, Debug, Clone, Deserialize)]
#[serde(default)]
struct Capabilities {
    capabilities: Vec<String>,
    limits: Value,
}

#[derive(Debug)]
struct Entity {
    name: String,
    cli: Option<&'static str>,
    process: Option<Process>,
    client: Client,
    roster: ModelEntry,
    caps: Arc<Capabilities>,
}

impl Entity {
    fn usage_probe(&self) -> Option<UsageProbe> {
        match self.client {
            // /usage opens the interactive TUI. Its headless plan query takes
            // no session ID (supplying one would request token totals).
            Grok => Some(UsageProbe {
                command: &["grok", "usage", "--json"],
                windows: &["weekly"],
                parse: grok_usage,
            }),
            // The headless equivalent of the interactive /stats model table.
            GeminiAg => Some(UsageProbe {
                command: &["agy", "usage"],
                windows: &["weekly", "5h"],
                parse: agy_usage,
            }),
            _ => None,
        }
    }

    fn matches(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(crate::agent_name(name))
            || self
                .cli
                .is_some_and(|alias| alias.eq_ignore_ascii_case(name))
            || (self.name == "OpenRouter" && name.eq_ignore_ascii_case("aider"))
    }
}

pub(crate) type Reading = Result<(f64, String), &'static str>;

struct UsageProbe {
    command: &'static [&'static str],
    windows: &'static [&'static str],
    parse: fn(&str, &str) -> Reading,
}

// Match Codex's used percentage and fixed-precision UTC timestamps. Use
// the provider's actual reset instant, including changes in Pacific offset.
fn reading(used: f64, reset: &str) -> Reading {
    if !(0.0..=100.0).contains(&used) {
        return Err("invalid percentage");
    }
    let reset = reset
        .parse::<DateTime<Utc>>()
        .map_err(|_| "invalid reset")?;
    Ok((used, reset.to_rfc3339_opts(SecondsFormat::Nanos, true)))
}

pub(crate) fn grok_usage(text: &str, window: &str) -> Reading {
    let v: Value = serde_json::from_str(text).map_err(|_| "invalid Grok usage JSON")?;
    if v["status"] != "ok" || !v["partialFailure"].is_null() {
        return Err("Grok usage unavailable");
    }
    if v["period"] != window {
        return Err("missing weekly allowance");
    }
    reading(
        v["usedPercent"].as_f64().ok_or("missing used percentage")?,
        v["resetsAt"].as_str().ok_or("missing reset")?,
    )
}

pub(crate) fn agy_usage(text: &str, window: &str) -> Reading {
    let label = match window {
        "weekly" => "Weekly Limit Remaining",
        "5h" => "Five Hour Limit Remaining",
        "monthly" => "Monthly Limit Remaining",
        _ => return Err("unknown window"),
    };
    let mut rows = text.lines().filter_map(|line| {
        let mut fields = line.split('\t').map(str::trim);
        // agy also reports the independent Claude and GPT pool.
        let model = fields.next()?.to_ascii_lowercase();
        ((model == "gemini models" || model.starts_with("gemini-"))
            && fields.next()?.eq_ignore_ascii_case(label))
        .then_some((model, fields.next(), fields.next()))
    });
    let (model, percent, reset) = rows.next().ok_or("missing Gemini window")?;
    let mut seen = std::collections::BTreeSet::from([model]);
    // Per-model rows can repeat the shared pool. Never average different limits.
    for (model, other, end) in rows {
        if !seen.insert(model) || (percent, reset) != (other, end) {
            return Err("duplicate or conflicting Gemini window");
        }
    }
    let remaining = percent
        .and_then(|s| s.strip_suffix('%'))
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|n| (0.0..=100.0).contains(n))
        .ok_or("invalid remaining percentage")?;
    reading(100.0 - remaining, reset.ok_or("missing reset")?)
}

type Windows = BTreeMap<&'static str, Result<Quota, &'static str>>;

fn observation(
    agent: &str,
    window: &str,
    at: &str,
    source: &str,
    value: Reading,
) -> Result<Quota, &'static str> {
    value.map(|(used_pct, reset)| Quota {
        agent: agent.into(),
        window: window.into(),
        observed_at: at.into(),
        source: source.into(),
        unavailable_since: None,
        probe_failed_at: None,
        used_pct,
        resets_at: Some(reset),
    })
}

impl UsageProbe {
    fn parse_windows(
        &self,
        agent: &str,
        output: Result<&str, &'static str>,
        at: &str,
        source: &str,
    ) -> Windows {
        let mut rows = Windows::new();
        for &window in self.windows {
            let result = output.and_then(|text| (self.parse)(text, window));
            rows.insert(window, observation(agent, window, at, source, result));
        }
        // Only an explicit allowance can introduce this optional window.
        if let Ok(text) = output
            && let Ok(value) = (self.parse)(text, "monthly")
        {
            rows.insert(
                "monthly",
                observation(agent, "monthly", at, source, Ok(value)),
            );
        }
        rows
    }
}

// Readings recorded with `aeon record probe` in the state dir's records.
// Preserve the source timestamp, never the time a saved file was re-read.
pub(crate) fn recorded_probes(state: &Path, agent: &str) -> io::Result<Vec<Quota>> {
    let mut rows = Vec::new();
    let dir = crate::store::ledger_dir(state);
    if !dir.try_exists()? {
        return Ok(rows);
    }
    let mut files: Vec<_> = std::fs::read_dir(&dir)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl") && p.is_file())
        .collect();
    files.sort();
    for path in files {
        recorded_tail(File::open(path)?, agent, &mut rows)?;
    }
    Ok(rows)
}

fn recorded_tail(file: File, agent: &str, rows: &mut Vec<Quota>) -> io::Result<()> {
    sessions::quota_tail(file, |line| {
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            return;
        };
        if v["event"] != "probe" || v["agent"] != agent {
            return;
        }
        let Some(source) = v["source"].as_str() else {
            return;
        };
        if !matches!(
            (agent, source),
            (
                "Claude",
                "record" | "harness" | "get_usage" | "claude-stream"
            ) | (
                "Gemini-AG",
                "record" | "agy" | "agy usage" | "/stats model" | "cli"
            )
        ) {
            return;
        }
        let Some(window @ ("weekly" | "5h" | "monthly")) = v["window"].as_str() else {
            return;
        };
        let Some(at) = sessions::quota_time(v.get("observed_at").unwrap_or(&v["ts"])) else {
            return;
        };
        let (Some(used), Some(reset)) = (v["used_pct"].as_f64(), v["resets_at"].as_str()) else {
            return;
        };
        if let Ok(q) = observation(agent, window, &at, source, reading(used, reset)) {
            rows.push(q);
        }
    })
}

#[derive(Debug, PartialEq)]
pub struct QuotaError {
    pub agent: String,
    pub run_id: String,
    pub window: Option<&'static str>,
    pub resets_at: Option<String>,
    pub matched_text: String,
}

// Only persist the matched phrase, never arbitrary surrounding output.
// A transient 429 or a process exit alone says nothing about the plan.
fn refusal(client: Client, line: &str) -> Option<&str> {
    let phrases: &[&str] = match client {
        GeminiAg => &[
            "quota has been exhausted",
            "exhausted your capacity",
            "exhausted your quota",
            "quota_exceeded",
        ],
        Claude => &[
            "you've hit your limit",
            "you’ve hit your limit",
            "claude usage limit reached",
            "you've hit your weekly limit",
            "you've hit your session limit",
            "usage limit reached",
        ],
        Codex => &[
            "usage_limit_reached",
            "hit your usage limit",
            "usage limit reached",
            "insufficient_quota",
            "exceeded your current quota",
        ],
        Grok => &["usage balance exhausted", "usage limit reached"],
        _ => return None,
    };
    phrases
        .iter()
        .chain(
            [
                "weekly limit reached",
                "5-hour limit reached",
                "quota exceeded",
                "quota exhausted",
                "quota has been exceeded",
                "reached your weekly limit",
                "hit your 5-hour limit",
                "quota limit reached",
                "usage limit exceeded",
                "weekly limit exceeded",
            ]
            .iter(),
        )
        .find_map(|s| line.find(s).map(|i| &line[i..i + s.len()]))
}

fn named_window(line: &str) -> Option<&'static str> {
    let mut found = (line.contains("5 hour") || line.contains("five hour")).then_some("5h");
    for word in line.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_') {
        let window = match word {
            "5h" | "5-hour" | "five-hour" | "five_hour" => "5h",
            "weekly" | "seven_day" | "7-day" => "weekly",
            "monthly" => "monthly",
            "primary" => "primary",
            "secondary" => "secondary",
            _ => continue,
        };
        if found.is_some_and(|prev| prev != window) {
            return None;
        }
        found = Some(window);
    }
    found
}

fn refusal_reset(line: &str) -> Option<String> {
    let part = [
        "resets_at",
        "reset_at",
        "resetsat",
        "resets at",
        "reset at",
        "resets",
        "reset",
        "try again at",
    ]
    .iter()
    .find_map(|key| line.split_once(key).map(|(_, suffix)| suffix))?;
    let value = part
        .trim_start_matches([' ', ':', '"', '='])
        .split(|c: char| !c.is_ascii_digit() && !"-+:tz.".contains(c))
        .next()?
        .trim_end_matches('.');
    if matches!(value.len(), 10 | 13)
        && let Ok(n) = value.parse::<i64>()
    {
        return sessions::quota_time(&Value::from(n));
    }
    sessions::quota_time(&Value::String(value.to_ascii_uppercase()))
}

fn classify(agent: &Entity, text: &str, exit: i32, run_id: &str) -> Option<QuotaError> {
    if exit == 0 || text.len() > 8 * 1024 * 1024 {
        return None;
    }
    for raw in text.lines().rev().filter(|s| s.len() <= 8192) {
        let line = raw.to_ascii_lowercase();
        // JSON tool results, prompts and ordinary assistant messages can quote
        // a refusal from another run. Only inspect provider error events.
        if line.trim_start().starts_with('{')
            && let Ok(v) = serde_json::from_str::<Value>(raw)
            && v["error"].is_null()
            && v["is_error"] != true
            && !matches!(
                v["type"].as_str(),
                Some("error" | "turn.failed" | "usage_limit_reached")
            )
        {
            continue;
        }
        if agent.client == GeminiAg && (line.contains("claude") || line.contains("gpt")) {
            continue;
        }
        let Some(matched) = refusal(agent.client, &line) else {
            continue;
        };
        let index = line.find(matched)?;
        let context = line.split(". ").find(|s| s.contains(matched))?;
        return Some(QuotaError {
            agent: agent.name.clone(),
            run_id: run_id.into(),
            window: named_window(context),
            resets_at: refusal_reset(&line),
            matched_text: raw[index..index + matched.len()].into(),
        });
    }
    None
}

fn read_usage(stdout: impl Read) -> Result<String, &'static str> {
    const MAX: u64 = 64 * 1024;
    let mut text = String::new();
    stdout
        .take(MAX + 1)
        .read_to_string(&mut text)
        .map_err(|_| "cannot read usage output")?;
    if text.len() as u64 > MAX {
        return Err("oversized usage output");
    }
    Ok(text)
}

/// Run only the dispatch's own CLI with fixed read-only arguments. Never
/// forward its stderr or raw output into the ledger.
pub(crate) fn capture_usage(
    program: &std::ffi::OsStr,
    command: &[&str],
) -> Result<String, &'static str> {
    // A standalone `run --agent ... -- arbitrary-program` must not run
    // the arbitrary program a second time outside the supervised tree.
    let (cli, args) = command.split_first().ok_or("missing usage command")?;
    if !Path::new(program)
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case(cli))
    {
        return Err("dispatch program is not the usage CLI");
    }
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "cannot start usage command")?;
    let deadline = Instant::now() + crate::discover::PROBE_LIMIT;
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(read_usage(stdout));
    });
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                return rx
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .map_err(|_| "usage output timed out")?;
            }
            Ok(Some(_)) => return Err("usage command failed"),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("usage command timed out");
            }
        }
    }
}

fn third_party(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    model.contains("claude") || model.contains("gpt")
}

pub(crate) fn third_party_model(args: &[std::ffi::OsString]) -> bool {
    let mut args = args.iter().filter_map(|s| s.to_str());
    while let Some(arg) = args.next() {
        let model = match arg {
            "--model" | "-m" => args.next(),
            _ => arg.strip_prefix("--model="),
        };
        if let Some(model) = model {
            return third_party(model);
        }
    }
    false
}

fn captured(logs: &Path, name: &str) -> String {
    let mut text = String::new();
    if let Ok(file) = File::open(logs.join(name)) {
        let _ = sessions::quota_tail(file, |line| {
            if let Ok(s) = std::str::from_utf8(line) {
                text.push_str(s);
                text.push('\n');
            }
        });
    }
    text
}

fn claude_stream(text: &str, at: &str) -> Windows {
    let mut rows = Windows::new();
    for line in text.lines().filter(|s| s.contains("rate_limit_event")) {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v["type"] != "rate_limit_event" {
            continue;
        }
        let info = v.get("rate_limit_info").unwrap_or(&v["rateLimitInfo"]);
        let window = match info["rateLimitType"].as_str() {
            Some("five_hour") => "5h",
            Some("seven_day") => "weekly",
            Some("monthly") => "monthly",
            _ => continue,
        };
        let result = match (
            info["utilization"].as_f64(),
            sessions::quota_time(&info["resetsAt"]),
        ) {
            (Some(fraction), Some(reset)) => reading(fraction * 100., &reset),
            _ => Err("invalid rate limit event"),
        };
        rows.insert(
            window,
            observation("Claude", window, at, "claude-stream", result),
        );
    }
    rows
}

fn latest_windows(agent: &Entity, root: &Path, expected: &[&'static str]) -> Windows {
    let mut rows = Windows::new();
    let home = if agent.client == Codex {
        agent.home()
    } else {
        Ok(root.to_owned())
    };
    let Ok(parsed) = home.and_then(|dir| agent.quota(&dir)) else {
        return rows;
    };
    for q in parsed {
        let Some(window) = expected
            .iter()
            .copied()
            .chain(["monthly"])
            .find(|&w| w == q.window)
        else {
            continue;
        };
        if rows
            .get(window)
            .and_then(|r| r.as_ref().ok())
            .is_none_or(|prev| q.observed_at >= prev.observed_at)
        {
            rows.insert(window, Ok(q));
        }
    }
    rows
}

/// Sample before launch and when the end record is written. Also keep the
/// second sample when the runner returns early without writing an end.
pub(crate) fn with_usage<T>(
    name: &str,
    run_id: &str,
    root: &Path,
    logs: &Path,
    mut capture: impl FnMut(&[&str]) -> Result<String, &'static str>,
    run: impl FnOnce(&mut dyn FnMut(&mut Value)) -> T,
) -> T {
    let Some(agent) = REGISTRY.lookup(name) else {
        return run(&mut |_| {});
    };
    let probe = agent.usage_probe();
    let (source, expected) = match &probe {
        Some(p) => (p.command.join(" "), p.windows),
        None if agent.client == Codex => {
            ("rollout.rate_limits".into(), &["primary", "secondary"][..])
        }
        None if agent.client == Claude => ("Claude get_usage".into(), &["5h", "weekly"][..]),
        _ => return run(&mut |_| {}),
    };
    let mut sample = |phase: &str, stdout: &str| {
        let output = probe.as_ref().map(|p| (p, capture(p.command)));
        let at =
            DateTime::<Utc>::from(SystemTime::now()).to_rfc3339_opts(SecondsFormat::Nanos, true);
        let stream = agent.client == Claude && phase == "end";
        let mut rows = match output {
            Some((p, out)) => {
                p.parse_windows(agent.name(), out.as_deref().map_err(|&e| e), &at, &source)
            }
            None if stream => claude_stream(stdout, &at),
            None => latest_windows(agent, root, expected),
        };
        for &window in expected {
            rows.entry(window)
                .or_insert(Err("missing or invalid quota window"));
        }
        let dispatch = crate::ledger::quota::Dispatch {
            agent: agent.name(),
            run_id,
            phase,
            observed_at: &at,
            source: if stream { "claude-stream" } else { &source },
        };
        match dispatch.record(root, rows) {
            Ok(ids) => serde_json::json!(ids),
            Err(err) => {
                eprintln!("quota {phase}: {err}");
                Value::Null
            }
        }
    };
    let start = sample("start", "");
    let mut ended = false;
    let outcome = run(&mut |row| match row["event"].as_str() {
        Some("start") => row["reading_ids"] = start.clone(),
        Some("end") => {
            ended = true;
            let stdout = captured(logs, "stdout.log");
            row["reading_ids"] = sample("end", &stdout);
            let exit = row["exit"].as_i64().unwrap_or(0) as i32;
            if exit != 0
                && let Some(error) = agent
                    .quota_error(&captured(logs, "stderr.log"), exit, run_id)
                    .or_else(|| agent.quota_error(&stdout, exit, run_id))
            {
                match crate::ledger::quota::record_error(root, &error) {
                    Ok(id) => row["quota_error_id"] = id.into(),
                    Err(err) => eprintln!("quota error: {err}"),
                }
            }
        }
        _ => {}
    });
    if !ended {
        sample("end", "");
    }
    outcome
}

impl Agent for Entity {
    fn name(&self) -> &str {
        &self.name
    }
    fn platform(&self) -> &dyn Platform {
        match self.client {
            Codex => &OPENAI,
            Claude => &ANTHROPIC,
            Grok => &XAI,
            GeminiAg | GeminiGpt | GeminiCli => &GOOGLE,
            DeepSeek | Aider => &ROUTER,
        }
    }
    fn models(&self) -> &[String] {
        &self.roster.models
    }
    fn default_model(&self) -> Option<&str> {
        self.roster.default.as_deref()
    }
    fn default_effort(&self) -> Option<&str> {
        self.roster.default_effort.as_deref()
    }
    fn home(&self) -> io::Result<PathBuf> {
        match self.client {
            Codex => sessions::Codex::home(),
            Claude => sessions::Claude::home(),
            Grok => sessions::Grok::home(),
            GeminiCli => sessions::GeminiCli::home(),
            // Antigravity's dispatch totals and readings are recorded in the state dir.
            GeminiAg | GeminiGpt => crate::store::root(),
            DeepSeek | Aider => env::current_dir(),
        }
    }
    fn session_adapter(&self) -> &dyn SessionAdapter {
        match self.client {
            Codex => &sessions::Codex,
            Claude => &sessions::Claude,
            Grok => &sessions::Grok,
            GeminiAg | GeminiGpt => &sessions::GeminiAg,
            GeminiCli => &sessions::GeminiCli,
            DeepSeek => &sessions::DeepSeek,
            Aider => &sessions::Aider,
        }
    }
    fn quota(&self, home: &Path) -> io::Result<Vec<Quota>> {
        // Claude and Gemini-AG show their plan usage only interactively; the
        // readings arrive by `aeon record probe` into the state dir, which
        // is `home` here. No usage file is read from any other tree.
        if matches!(self.client, GeminiAg | Claude) {
            return match recorded_probes(home, self.name()) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
                other => other,
            };
        }
        let mut rows = self.session_adapter().quota(home)?;
        if self.client == Grok {
            rows.retain(|q| {
                q.source == "unified.billing" && matches!(q.window.as_str(), "weekly" | "monthly")
            });
        }
        Ok(rows)
    }
    fn quota_error(&self, text: &str, exit: i32, run_id: &str) -> Option<QuotaError> {
        classify(self, text, exit, run_id)
    }
    fn capabilities(&self) -> &[String] {
        &self.caps.capabilities
    }
    fn requires_ok(&self, need: &str) -> bool {
        let Some((key, amount)) = need.split_once(':') else {
            return self.capabilities().iter().any(|cap| cap == need);
        };
        let limit = match key {
            "context" => "context_window",
            "output" => "max_output_tokens",
            "wall" => "wall_time_cap",
            "parallel" => "concurrent_runs",
            other => other,
        };
        self.caps.limits[limit]["value"]
            .as_f64()
            .is_some_and(|max| amount.parse::<f64>().is_ok_and(|n| n >= 0. && n <= max))
    }
    fn parse_report(&self, text: &str) -> Option<RunReport> {
        let report = report::parse(self, text)?;
        if self.client == GeminiAg && report.model.as_deref().is_some_and(third_party) {
            return None;
        }
        Some(report)
    }
}

pub struct Registry(Vec<Entity>);

fn snapshot<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<BTreeMap<String, T>> {
    const MAX: u64 = 2 * 1024 * 1024;
    let mut bytes = Vec::new();
    File::open(path)?.take(MAX + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized agent snapshot",
        ));
    }
    let mut entries: BTreeMap<String, Value> = serde_json::from_slice(&bytes)?;
    if entries.len() > 4096 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "too many agent entries",
        ));
    }
    entries.retain(|k, _| !k.starts_with('_'));
    entries
        .into_iter()
        .map(|(name, v)| {
            if name.is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid agent name",
                ));
            }
            Ok((name, serde_json::from_value(v)?))
        })
        .collect()
}

/// A model's specific limit takes precedence over an agent-wide fallback.
/// Metered clients may share the OpenRouter capability record.
pub(crate) fn context_window(root: &Path, agent: &str, model: &str) -> io::Result<usize> {
    fn limit(v: &Value) -> Option<&Value> {
        v["limits"]
            .get("context_window")
            .or_else(|| v.get("context_window"))
    }
    let dir = crate::store::config_dir(root);
    let load = |name: &str| -> io::Result<Value> {
        let path = dir.join(name);
        if !path.try_exists()? {
            return Ok(Value::Null);
        }
        let mut data = snapshot::<Value>(&path)?;
        Ok(data
            .remove(agent)
            .or_else(|| {
                if agent.ends_with("-OR") {
                    data.remove("OpenRouter")
                } else {
                    None
                }
            })
            .unwrap_or_default())
    };
    let caps = load("capabilities.json")?;
    let roster = load("models.json")?;
    limit(&roster["models"][model])
        .or_else(|| limit(&caps["models"][model]))
        .or_else(|| limit(&roster))
        .or_else(|| limit(&caps))
        .and_then(|n| n.get("value").unwrap_or(n).as_u64())
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n > 0)
        .ok_or_else(|| io::Error::other(format!("unknown context_window for {agent} ({model})")))
}

impl Registry {
    /// Load Aeon's registry in `home` (agents.json, and capabilities.json
    /// when present).
    pub fn load(home: &Path) -> io::Result<Self> {
        let book = registry::Book::open(home)?;
        let models = book
            .agents
            .into_iter()
            .map(|(name, e)| {
                let mut models = e.models;
                for m in e.pairs.keys() {
                    if !models.contains(m) {
                        models.push(m.clone());
                    }
                }
                let entry = ModelEntry {
                    host: e.host,
                    models,
                    default: e.default,
                    default_effort: e.default_effort,
                };
                (name, entry)
            })
            .collect();
        let caps = home.join("capabilities.json");
        let caps = if caps.try_exists()? {
            snapshot(&caps)?
        } else {
            BTreeMap::new()
        };
        Ok(Self::build(models, caps))
    }

    fn build(
        mut models: BTreeMap<String, ModelEntry>,
        caps: BTreeMap<String, Capabilities>,
    ) -> Self {
        let shared = Arc::new(caps.get("OpenRouter").cloned().unwrap_or_default());
        let router_effort = models
            .get("OpenRouter")
            .and_then(|r| r.default_effort.clone())
            .filter(|effort| effort.len() <= 256);
        let mut agents = Vec::new();
        let mut add = |name: String, client, cli, process, mut roster: ModelEntry| {
            let router = matches!(client, Aider | DeepSeek);
            if roster.models.is_empty() {
                roster.models.extend(roster.default.clone());
            }
            if router {
                if roster.default_effort.is_none() {
                    roster.default_effort = router_effort.clone();
                }
                if roster.default.is_none() {
                    roster.default = roster.models.first().cloned();
                }
            }
            let caps = match caps.get(&name) {
                Some(entry) => Arc::new(entry.clone()),
                None if router => Arc::clone(&shared),
                None => Arc::default(),
            };
            agents.push(Entity {
                cli,
                process,
                name,
                client,
                roster,
                caps,
            });
        };
        for &(name, client, cli, process) in CLIENTS {
            add(
                name.to_owned(),
                client,
                cli,
                process,
                models.remove(name).unwrap_or_default(),
            );
        }
        // Every other enrolled or discovered agent runs through a generic client.
        for (name, roster) in models {
            add(name, Aider, None, None, roster);
        }
        Self(agents)
    }

    pub fn all(&self) -> impl Iterator<Item = &dyn Agent> {
        self.0.iter().map(|e| e as &dyn Agent)
    }

    fn lookup(&self, name: &str) -> Option<&Entity> {
        self.0.iter().find(|e| e.matches(name))
    }

    pub fn get(&self, name: &str) -> Option<&dyn Agent> {
        self.lookup(name).map(|e| e as &dyn Agent)
    }
}

// Aeon's own registry; a damaged file leaves the built-in clients.
static REGISTRY: LazyLock<Registry> = LazyLock::new(|| {
    Registry::load(&registry::home())
        .unwrap_or_else(|_| Registry::build(BTreeMap::new(), BTreeMap::new()))
});

pub fn all() -> impl Iterator<Item = &'static dyn Agent> {
    REGISTRY.all()
}
pub fn get(name: &str) -> Option<&'static dyn Agent> {
    REGISTRY.get(name)
}

// Historical ledgers also contain clients absent from the local roster.
pub(crate) fn metered(name: &str) -> bool {
    get(name).map_or_else(
        || name.ends_with("-OR"),
        |agent| agent.platform().billing() == Billing::Metered,
    )
}

pub fn session_client(arg: &str) -> Option<&'static dyn Agent> {
    REGISTRY
        .0
        .iter()
        .find(|e| e.cli == Some(arg))
        .map(|e| e as &dyn Agent)
}

pub(crate) fn matches_process(process: Process, name: &str) -> bool {
    name.eq_ignore_ascii_case(&format!("{process:?}"))
        || REGISTRY
            .lookup(name)
            .is_some_and(|e| e.process == Some(process))
}

pub(crate) fn is_antigravity(name: &str) -> bool {
    REGISTRY.lookup(name).is_some_and(|a| {
        matches!(a.client, GeminiAg | GeminiGpt) && a.name == crate::agent_name(name)
    })
}

#[cfg(test)]
mod tests;
