// SPDX-License-Identifier: BSD-3-Clause
//! Agent identities for the live monitor, session readers and quota ledger.
//! The roster is Aeon's own registry (registry.rs).
use crate::names::agent_name;
use crate::{
    Agent as Process, quiet,
    sessions::{self, Quota, SessionAdapter},
};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    env,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::LazyLock,
};

pub mod registry;
pub(crate) mod usage;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Billing {
    Quota,
    Metered,
}

// Only client bindings live here. The registry supplies the models.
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

/// A client Aeon can start, watch or read, as the registry knows it.
#[derive(Debug)]
pub struct Agent {
    name: String,
    cli: Option<&'static str>,
    process: Option<Process>,
    client: Client,
    host: String,
    default_model: Option<String>,
    /// Its owner uses it no more: reports leave it out.
    retired: bool,
}

impl Agent {
    fn routed(&self) -> bool {
        self.name == "OpenRouter" || self.name.ends_with("-OR") || self.host == "openrouter"
    }

    fn usage_probe(&self) -> Option<Probe> {
        match self.client {
            Grok => Some(GROK_USAGE),
            GeminiAg => Some(AGY_USAGE),
            _ => None,
        }
    }

    fn matches(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(&agent_name(name))
            || self
                .cli
                .is_some_and(|alias| alias.eq_ignore_ascii_case(name))
            || (self.name == "OpenRouter" && name.eq_ignore_ascii_case("aider"))
    }
}

pub(crate) type Reading = Result<(f64, String), &'static str>;

/// A CLI's own command that tells its usage: it sends no prompt and spends no
/// tokens.
#[derive(Clone, Copy, Debug)]
pub struct Probe {
    /// The name of the CLI and its arguments.
    pub command: &'static [&'static str],
    /// The windows `parse` is asked for.
    pub windows: &'static [&'static str],
    /// Reads the CLI's own format: the share used and the reset (RFC 3339).
    pub parse: fn(&str, &str) -> Reading,
}

/// `/usage` opens the interactive TUI. Its headless plan query takes no
/// session ID (supplying one would request token totals).
pub(crate) const GROK_USAGE: Probe = Probe {
    command: &["grok", "usage", "--json"],
    windows: &["weekly"],
    parse: grok_usage,
};
/// The headless equivalent of the interactive /stats model table.
pub(crate) const AGY_USAGE: Probe = Probe {
    command: &["agy", "usage"],
    windows: &["weekly", "5h"],
    parse: agy_usage,
};

// Match Codex's used percentage and fixed-precision UTC timestamps. Use
// the provider's actual reset instant, whatever its zone.
fn reading(used: f64, reset: &str) -> Reading {
    if !(0.0..=100.0).contains(&used) {
        return Err("invalid percentage");
    }
    let reset = reset
        .parse::<DateTime<Utc>>()
        .map_err(|_| "invalid reset")?;
    Ok((used, crate::clock::nanos(reset)))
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

impl Probe {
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
// Packed files hold none that is missed: a file is packed once records.db has
// its readings, and only what is new is looked for here.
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
    // One that says the same again is no record.
    let again = crate::store::readings::again(state);
    rows.extend(again.iter().filter_map(|v| recorded(v, agent)));
    Ok(rows)
}

fn recorded_tail(file: File, agent: &str, rows: &mut Vec<Quota>) -> io::Result<()> {
    sessions::quota_tail(file, |line| {
        let v = serde_json::from_slice::<Value>(line);
        rows.extend(v.ok().and_then(|v| recorded(&v, agent)));
    })
}

/// The reading in a record, when it is one of `agent` from a known source.
fn recorded(v: &Value, agent: &str) -> Option<Quota> {
    if v["event"] != "probe" || v["agent"] != agent {
        return None;
    }
    let source = v["source"].as_str()?;
    if !matches!(
        (agent, source),
        (
            "Claude",
            "record" | "harness" | "get_usage" | "claude-stream" | crate::store::statusline::SOURCE
        ) | (
            "Gemini-AG",
            "record" | "agy" | "agy usage" | "/stats model" | "cli"
        )
    ) {
        return None;
    }
    let window @ ("weekly" | "5h" | "monthly") = v["window"].as_str()? else {
        return None;
    };
    let at = sessions::quota_time(v.get("observed_at").unwrap_or(&v["ts"]))?;
    let (used, reset) = (v["used_pct"].as_f64()?, v["resets_at"].as_str()?);
    observation(agent, window, &at, source, reading(used, reset)).ok()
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

fn classify(agent: &Agent, text: &str, exit: i32, run_id: &str) -> Option<QuotaError> {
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
    let mut command = quiet::command(program);
    let (limit, most) = (crate::discover::PROBE_LIMIT, crate::discover::PRINTS);
    let out =
        quiet::output(command.args(args), vec![], limit, most).map_err(|e| match e.kind() {
            io::ErrorKind::TimedOut => "usage command timed out",
            io::ErrorKind::FileTooLarge => "oversized usage output",
            _ => "cannot start usage command",
        })?;
    if !out.status.success() {
        return Err("usage command failed");
    }
    String::from_utf8(out.stdout).map_err(|_| "cannot read usage output")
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

fn latest_windows(agent: &Agent, root: &Path, expected: &[&'static str]) -> Windows {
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
        let at = crate::clock::nanos(crate::clock::now());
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

impl Agent {
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn billing(&self) -> Billing {
        match self.client {
            // An agent that was only seen has the generic client, wherever it
            // runs: the recorded host tells.
            DeepSeek | Aider if self.routed() => Billing::Metered,
            _ => Billing::Quota,
        }
    }
    pub fn default_model(&self) -> Option<&str> {
        self.default_model.as_deref()
    }
    /// Where its own logs are. Only the program `aeon` looks there for its
    /// user: a test finds a folder that is not there, whoever runs it, and so
    /// does another program with this library.
    pub fn home(&self) -> io::Result<PathBuf> {
        if matches!(self.client, Codex | Claude | Grok | GeminiCli) && !crate::host::watched() {
            return Ok(crate::scratch::nowhere());
        }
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
    pub fn session_adapter(&self) -> &dyn SessionAdapter {
        match self.client {
            Codex => &sessions::Codex,
            Claude => &sessions::Claude,
            Grok => &sessions::Grok,
            GeminiAg | GeminiGpt => &sessions::GeminiAg,
            GeminiCli => &sessions::GeminiCli,
            DeepSeek | Aider => &sessions::DeepSeek,
        }
    }
    pub fn quota(&self, home: &Path) -> io::Result<Vec<Quota>> {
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
    pub fn quota_error(&self, text: &str, exit: i32, run_id: &str) -> Option<QuotaError> {
        classify(self, text, exit, run_id)
    }
}

pub struct Registry(Vec<Agent>);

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
    /// Load Aeon's registry, `agents.json` in `home`.
    pub fn load(home: &Path) -> io::Result<Self> {
        Ok(Self::build(registry::Book::open(home)?.agents))
    }

    fn build(mut entries: BTreeMap<String, registry::Entry>) -> Self {
        let mut agents = Vec::new();
        let mut add = |name: String, client, cli, process, entry: registry::Entry| {
            let first = || entry.models.first().or(entry.pairs.keys().next()).cloned();
            let router = matches!(client, Aider | DeepSeek);
            agents.push(Agent {
                name,
                cli,
                process,
                client,
                default_model: entry.default.clone().or_else(|| first().filter(|_| router)),
                host: entry.host,
                retired: entry.retired,
            });
        };
        for &(name, client, cli, process) in CLIENTS {
            let entry = entries.remove(name).unwrap_or_default();
            add(name.to_owned(), client, cli, process, entry);
        }
        // Every other enrolled or discovered agent runs through a generic client.
        for (name, entry) in entries {
            add(name, Aider, None, None, entry);
        }
        Self(agents)
    }

    fn lookup(&self, name: &str) -> Option<&Agent> {
        let exact = self.0.iter().find(|e| e.name.eq_ignore_ascii_case(name));
        exact.or_else(|| self.0.iter().find(|e| e.matches(name)))
    }

    /// Historical ledgers also contain clients absent from the local roster.
    fn metered(&self, name: &str) -> bool {
        let name = agent_name(name);
        self.lookup(&name).map_or_else(
            || name.ends_with("-OR"),
            |agent| agent.billing() == Billing::Metered,
        )
    }

    fn retired(&self) -> Vec<&str> {
        let gone = self.0.iter().filter(|a| a.retired);
        gone.map(Agent::name).collect()
    }
}

// Aeon's own registry; a damaged file leaves the built-in clients, and so do
// unit tests, which never read the user's.
static REGISTRY: LazyLock<Registry> = LazyLock::new(|| {
    if cfg!(test) {
        return Registry::build(BTreeMap::new());
    }
    Registry::load(&registry::home()).unwrap_or_else(|_| Registry::build(BTreeMap::new()))
});

pub fn get(name: &str) -> Option<&'static Agent> {
    REGISTRY.lookup(name)
}

/// The agents marked as no longer used (`aeon agents set NAME --retired yes`).
pub(crate) fn retired() -> Vec<&'static str> {
    REGISTRY.retired()
}

/// Whether OpenRouter serves this agent, by any name it carried, and bills
/// each use to the one account all of them share.
pub(crate) fn metered(name: &str) -> bool {
    REGISTRY.metered(name)
}

pub fn session_client(arg: &str) -> Option<&'static Agent> {
    REGISTRY.0.iter().find(|e| e.cli == Some(arg))
}

pub(crate) fn matches_process(process: Process, name: &str) -> bool {
    name.eq_ignore_ascii_case(&format!("{process:?}"))
        || REGISTRY
            .lookup(name)
            .is_some_and(|e| e.process == Some(process))
}

pub(crate) fn is_antigravity(name: &str) -> bool {
    REGISTRY
        .lookup(name)
        .is_some_and(|a| matches!(a.client, GeminiAg | GeminiGpt) && a.name == agent_name(name))
}

#[cfg(test)]
mod tests;
