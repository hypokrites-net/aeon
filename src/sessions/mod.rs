// SPDX-License-Identifier: BSD-3-Clause
//! Read-only snapshots of CLI session usage. None means unavailable, even in sums.
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, BufRead, Read},
    path::{Path, PathBuf},
};

mod aider;
mod claude;
pub(crate) mod claude_live;
mod codex;
pub(crate) mod codex_live;
mod deepseek;
mod gemini_ag;
mod gemini_cli;
pub(crate) mod turn;
pub use gemini_ag::GeminiAg;
pub use gemini_cli::GeminiCli;
mod grok;
pub(crate) mod grok_bot;
pub use aider::Aider;
pub use claude::Claude;
pub(crate) use claude::counters as claude_usage;
pub use codex::Codex;
pub(crate) use codex::log_usage as codex_usage;
pub use deepseek::DeepSeek;
pub(crate) use deepseek::parse_turn as aider_turn;
pub use grok::Grok;
pub(crate) use grok::log_usage as grok_usage;

/// Tokens (total, output) the CLI's own session files recorded for runs
/// that started within [start, end]: how a calibration attempt's spend is
/// read for CLIs that write no usage file. None when no session matched.
pub fn session_spend(
    adapter: &dyn SessionAdapter,
    home: &Path,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Option<(u64, u64)> {
    let report = adapter.scan(home, Some(start)).ok()?;
    let mut out: Option<(u64, u64)> = None;
    for s in &report.sessions {
        let began = s.span.as_ref().and_then(|sp| sp.start);
        if began.is_some_and(|b| b < start || b > end) {
            continue;
        }
        let u = s.totals();
        let total = u.input_tokens.unwrap_or(0)
            + u.cached_input_tokens.unwrap_or(0)
            + u.output_tokens.unwrap_or(0);
        let o = out.get_or_insert((0, 0));
        o.0 += total;
        o.1 += u.output_tokens.unwrap_or(0);
    }
    out
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Quota {
    pub agent: String,
    pub window: String,
    pub used_pct: f64,
    pub resets_at: Option<String>,
    pub observed_at: String,
    pub source: String,
    /// When the window ended without a newer reading: this row is then only
    /// the last good reading, not current.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable_since: Option<String>,
    /// When the newest probe of this window failed (refused or unparsable)
    /// after this reading: the figure stands, but it is not a fresh one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_failed_at: Option<String>,
}

impl Quota {
    /// The ledger key survives replay and rebuilds, unlike a SQLite rowid.
    pub fn reading_id(&self) -> String {
        format!("{}:{}:{}", self.agent, self.window, self.observed_at)
    }
}

// Fixed precision UTC keeps SQLite text ordering chronological.
pub(crate) fn quota_time(value: &Value) -> Option<String> {
    let time = if let Some(n) = value.as_i64() {
        if n >= 100_000_000_000 {
            DateTime::from_timestamp_millis(n)?
        } else {
            DateTime::from_timestamp(n, 0)?
        }
    } else {
        value.as_str()?.parse::<DateTime<Utc>>().ok()?
    };
    Some(time.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
}

pub(crate) fn quota_tail(mut file: fs::File, mut visit: impl FnMut(&[u8])) -> io::Result<()> {
    use std::io::{Seek, SeekFrom};
    const LIMIT: u64 = 256 * 1024;
    let start = file.metadata()?.len().saturating_sub(LIMIT);
    let offset = start.saturating_sub(1); // Include the preceding newline at a record boundary.
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    file.take(LIMIT + start - offset).read_to_end(&mut bytes)?;
    for line in bytes.split(|b| *b == b'\n').skip(usize::from(start != 0)) {
        visit(line);
    }
    Ok(())
}

pub trait SessionAdapter {
    fn quota(&self, _home: &Path) -> io::Result<Vec<Quota>> {
        Ok(Vec::new())
    }

    fn scan(&self, home: &Path, since: Option<DateTime<Utc>>) -> io::Result<Report>;
}

#[derive(Default)]
pub struct Report {
    pub probes: BTreeMap<String, Vec<Value>>,
    pub sessions: Vec<Session>,
    pub malformed: usize,
    pub unknown: usize,
}

/// Dispatch totals without a recorded turn breakdown.
#[derive(Default)]
pub struct Summary {
    pub model: Option<String>,
    pub usage: Usage,
    pub prompt_tokens: Option<u64>,
}

pub struct Session {
    pub summary: Option<Summary>,
    pub span: Option<Span>,
    pub session_id: Option<String>,
    pub run_id: Option<String>,
    pub turns: Vec<Turn>,
}

#[derive(Default)]
pub struct Span {
    pub start: Option<DateTime<Utc>>,
    pub end: Option<DateTime<Utc>>,
}

#[derive(Default)]
pub struct Turn {
    pub reported: Option<Reported>,
    pub turn_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub usage: Usage,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_output_tokens: Option<u64>,
}

/// Additional source figures when the prompt split or exact counts are unavailable.
pub struct Reported {
    pub prompt_tokens: u64,
    pub rounded: bool,
    pub cost_usd: Option<f64>,
    pub session_cost_usd: Option<f64>,
}

impl Usage {
    pub fn combine(self, other: Self) -> Self {
        let sum = |a: Option<u64>, b: Option<u64>| a?.checked_add(b?);
        Self {
            input_tokens: sum(self.input_tokens, other.input_tokens),
            cached_input_tokens: sum(self.cached_input_tokens, other.cached_input_tokens),
            output_tokens: sum(self.output_tokens, other.output_tokens),
            reasoning_output_tokens: sum(
                self.reasoning_output_tokens,
                other.reasoning_output_tokens,
            ),
        }
    }

    fn to_json(self) -> Value {
        json!({
            "input_tokens": field(self.input_tokens),
            "cached_input_tokens": field(self.cached_input_tokens),
            "output_tokens": field(self.output_tokens),
            "reasoning_output_tokens": field(self.reasoning_output_tokens),
        })
    }
}

fn field<T: Into<Value>>(value: Option<T>) -> Value {
    value
        .map(Into::into)
        .unwrap_or_else(|| json!("unsupported"))
}

impl Session {
    pub fn totals(&self) -> Usage {
        if let Some(summary) = &self.summary {
            return summary.usage;
        }
        self.turns
            .iter()
            .map(|t| t.usage)
            .reduce(Usage::combine)
            .unwrap_or_default()
    }

    fn to_json(&self) -> Value {
        let model = self
            .turns
            .first()
            .and_then(|t| t.model.as_deref())
            .filter(|m| self.turns.iter().all(|t| t.model.as_deref() == Some(*m)));
        let turns: Vec<_> = self
            .turns
            .iter()
            .map(|t| {
                let mut turn = json!({
                    "turn_id": field(t.turn_id.as_deref()), "model": field(t.model.as_deref()),
                    "effort": t.effort.as_deref(),
                    "usage": t.usage.to_json()
                });
                if let Some(r) = &t.reported {
                    turn["usage"]["prompt_tokens"] = json!(r.prompt_tokens);
                    turn["usage"]["rounded"] = json!(r.rounded);
                    turn["usage"]["cost_usd"] = field(r.cost_usd);
                }
                turn
            })
            .collect();
        let mut session = json!({"session_id":field(self.session_id.as_deref()), "run_id":field(self.run_id.as_deref()),
               "model":field(model), "usage":self.totals().to_json(), "turns":turns});
        if let Some(summary) = &self.summary {
            session["model"] = field(summary.model.as_deref());
            session["turns"] = json!("unsupported");
            if let Some(n) = summary.prompt_tokens {
                session["usage"]["prompt_tokens"] = json!(n);
            }
        }
        if let Some(last) = self.turns.last().and_then(|t| t.reported.as_ref()) {
            let figures = self.turns.iter().filter_map(|t| t.reported.as_ref());
            let prompt = figures
                .clone()
                .try_fold(0u64, |n, r| n.checked_add(r.prompt_tokens));
            let cost = last
                .session_cost_usd
                .or_else(|| figures.clone().try_fold(0.0, |n, r| Some(n + r.cost_usd?)))
                .filter(|n| n.is_finite());
            session["usage"]["prompt_tokens"] = field(prompt);
            session["usage"]["rounded"] = json!(figures.into_iter().any(|r| r.rounded));
            session["usage"]["cost_usd"] = field(cost);
        }
        if let Some(span) = &self.span {
            let format = |t: DateTime<Utc>| t.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true);
            session["start"] = field(span.start.map(format));
            session["end"] = field(span.end.map(format));
        }
        session
    }
}

impl Report {
    pub fn to_json(&self) -> Value {
        let mut result = json!({"sessions":self.sessions.iter().map(Session::to_json).collect::<Vec<_>>(),
               "malformed":self.malformed, "unknown":self.unknown});
        if !self.probes.is_empty() {
            result["probes"] = json!(self.probes);
        }
        result
    }
}
fn label(v: &Value) -> Option<String> {
    v.as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
        .map(str::to_owned)
}

fn read_lines(
    reader: impl BufRead,
    report: &mut Report,
    mut accept: impl FnMut(Value, &mut Report) -> Option<()>,
) -> io::Result<()> {
    read_records(reader, report, |buf, report| {
        accept(serde_json::from_slice(buf).ok()?, report)
    })
}

fn read_records(
    mut reader: impl BufRead,
    report: &mut Report,
    mut accept: impl FnMut(&[u8], &mut Report) -> Option<()>,
) -> io::Result<()> {
    const MAX_LINE: usize = 1024 * 1024;

    let mut buf = Vec::new();
    loop {
        buf.clear();
        let n = reader
            .by_ref()
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        if n > MAX_LINE {
            if !buf.ends_with(b"\n") {
                reader.skip_until(b'\n')?;
            }
            report.malformed += 1;
        } else if accept(&buf, report).is_none() {
            report.malformed += 1;
        }
    }
    Ok(())
}

fn entries(root: &Path, dirs: bool) -> io::Result<Vec<PathBuf>> {
    match root.symlink_metadata() {
        Ok(m) if !m.is_dir() => return Ok(vec![]),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        result => {
            result?;
        }
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if (dirs && kind.is_dir()) || (!dirs && kind.is_file()) {
            paths.push(entry.path());
        }
    }
    paths.sort();
    Ok(paths)
}

fn dispatch_logs(home: &Path, prefix: &str) -> io::Result<BTreeMap<String, [Option<PathBuf>; 2]>> {
    let mut runs = BTreeMap::new();
    for manifest in entries(&home.join("logs"), true)? {
        for task in entries(&manifest, true)? {
            for path in entries(&task, false)? {
                let Some(name) = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .and_then(|s| s.strip_prefix(prefix))
                else {
                    continue;
                };
                let Some(id) = name
                    .strip_suffix(".report.md")
                    .or_else(|| name.strip_suffix(".log"))
                else {
                    continue;
                };
                if id.is_empty()
                    || id.len() > 128
                    || id.ends_with("-check")
                    || !id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                {
                    continue;
                }
                let pair = runs.entry(id.to_owned()).or_insert([None, None]);
                let index = usize::from(name.ends_with(".log"));
                pair[index] = Some(path);
            }
        }
    }
    Ok(runs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combine_adds_each_field_when_both_some() {
        let left = Usage {
            input_tokens: Some(1),
            cached_input_tokens: Some(10),
            output_tokens: Some(100),
            reasoning_output_tokens: Some(1000),
        };
        let right = Usage {
            input_tokens: Some(2),
            cached_input_tokens: Some(20),
            output_tokens: Some(200),
            reasoning_output_tokens: Some(2000),
        };
        let combined = left.combine(right);
        assert_eq!(combined.input_tokens, Some(3));
        assert_eq!(combined.cached_input_tokens, Some(30));
        assert_eq!(combined.output_tokens, Some(300));
        assert_eq!(combined.reasoning_output_tokens, Some(3000));
    }

    #[test]
    fn combine_is_none_when_either_side_is_none() {
        let full = Usage {
            input_tokens: Some(1),
            cached_input_tokens: Some(2),
            output_tokens: Some(3),
            reasoning_output_tokens: Some(4),
        };
        assert_eq!(
            Usage {
                input_tokens: None,
                ..full
            }
            .combine(full)
            .input_tokens,
            None
        );
        assert_eq!(
            full.combine(Usage {
                input_tokens: None,
                ..full
            })
            .input_tokens,
            None
        );
        assert_eq!(
            Usage {
                cached_input_tokens: None,
                ..full
            }
            .combine(full)
            .cached_input_tokens,
            None
        );
        assert_eq!(
            full.combine(Usage {
                cached_input_tokens: None,
                ..full
            })
            .cached_input_tokens,
            None
        );
        assert_eq!(
            Usage {
                output_tokens: None,
                ..full
            }
            .combine(full)
            .output_tokens,
            None
        );
        assert_eq!(
            full.combine(Usage {
                output_tokens: None,
                ..full
            })
            .output_tokens,
            None
        );
        assert_eq!(
            Usage {
                reasoning_output_tokens: None,
                ..full
            }
            .combine(full)
            .reasoning_output_tokens,
            None
        );
        assert_eq!(
            full.combine(Usage {
                reasoning_output_tokens: None,
                ..full
            })
            .reasoning_output_tokens,
            None
        );
    }

    #[test]
    fn combine_overflow_is_none() {
        let max = Usage {
            input_tokens: Some(u64::MAX),
            cached_input_tokens: Some(u64::MAX),
            output_tokens: Some(u64::MAX),
            reasoning_output_tokens: Some(u64::MAX),
        };
        let one = Usage {
            input_tokens: Some(1),
            cached_input_tokens: Some(1),
            output_tokens: Some(1),
            reasoning_output_tokens: Some(1),
        };
        let combined = max.combine(one);
        assert_eq!(combined.input_tokens, None);
        assert_eq!(combined.cached_input_tokens, None);
        assert_eq!(combined.output_tokens, None);
        assert_eq!(combined.reasoning_output_tokens, None);
    }

    #[test]
    fn combine_default_with_itself_stays_all_none() {
        let combined = Usage::default().combine(Usage::default());
        assert_eq!(combined.input_tokens, None);
        assert_eq!(combined.cached_input_tokens, None);
        assert_eq!(combined.output_tokens, None);
        assert_eq!(combined.reasoning_output_tokens, None);
    }

    #[test]
    fn label_keeps_normal_string() {
        let v = Value::String("hello".to_string());
        assert_eq!(label(&v), Some("hello".to_string()));
    }

    #[test]
    fn label_rejects_empty() {
        let v = Value::String(String::new());
        assert_eq!(label(&v), None);
    }

    #[test]
    fn label_accepts_256_chars() {
        let s: String = "a".repeat(256);
        let v = Value::String(s.clone());
        assert_eq!(label(&v), Some(s));
    }

    #[test]
    fn label_rejects_257_chars() {
        let s: String = "a".repeat(257);
        let v = Value::String(s);
        assert_eq!(label(&v), None);
    }

    #[test]
    fn label_rejects_control_char() {
        let v = Value::String("a\nb".to_string());
        assert_eq!(label(&v), None);
    }

    #[test]
    fn label_rejects_non_string() {
        let v = Value::from(3);
        assert_eq!(label(&v), None);
    }

    #[test]
    fn field_some_three_is_three() {
        let v = field(Some(3));
        assert_eq!(v, Value::from(3));
    }
}
