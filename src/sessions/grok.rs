// SPDX-License-Identifier: BSD-3-Clause
use super::{Report, Session, SessionAdapter, Span, Turn, Usage, label, read_lines};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};

pub struct Grok;

impl Grok {
    pub fn home() -> io::Result<PathBuf> {
        std::env::home_dir()
            .map(|p| p.join(".grok"))
            .ok_or_else(|| io::Error::other("cannot locate Grok home"))
    }
}

// Deserialize only billing and error metadata. Unknown fields are skipped.
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct Event {
    #[serde(alias = "timestamp", alias = "time", alias = "t")]
    ts: Value,
    msg: String,
    ctx: Context,
    #[serde(alias = "statusCode")]
    status: Value,
}
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct Context {
    config: Option<Config>,
    #[serde(alias = "statusCode")]
    status: Value,
    #[serde(alias = "err")]
    error: Option<BillingError>,
}
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum BillingError {
    Text(String),
    Detail {
        #[serde(default, alias = "statusCode")]
        status: Value,
        message: String,
    },
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    credit_usage_percent: f64,
    current_period: Period,
}
#[derive(serde::Deserialize)]
struct Period {
    r#type: String,
    #[serde(default)]
    start: Value,
    end: Value,
}

impl SessionAdapter for Grok {
    fn quota(&self, home: &Path) -> io::Result<Vec<super::Quota>> {
        let mut rows = Vec::new();
        let Some(file) = regular(&home.join("logs/unified.jsonl"))? else {
            return Ok(rows);
        };
        let mut period = None;
        super::quota_tail(file, |line| {
            let Ok(event) = serde_json::from_slice::<Event>(line) else {
                return;
            };
            let at = super::quota_time(&event.ts);
            if event.msg == "billing: fetched credits config" {
                let Some(config) = event.ctx.config else {
                    return;
                };
                let p = config.current_period;
                let Some(observed_at) = at.or_else(|| super::quota_time(&p.start)) else {
                    return;
                };
                let Some(reset) = super::quota_time(&p.end) else {
                    return;
                };
                if !(0.0..=100.0).contains(&config.credit_usage_percent)
                    || p.r#type.is_empty()
                    || p.r#type.len() > 32
                    || !p
                        .r#type
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'_')
                {
                    return;
                }
                period = Some((p.r#type.clone(), reset.clone()));
                rows.push(super::Quota {
                    agent: "Grok".into(),
                    window: p.r#type,
                    used_pct: config.credit_usage_percent,
                    resets_at: Some(reset),
                    observed_at,
                    source: "unified.billing".into(),
                    unavailable_since: None,
                    probe_failed_at: None,
                });
            } else if let Some(observed_at) = at {
                let (error, code) = match &event.ctx.error {
                    Some(BillingError::Text(s)) => (s.as_str(), false),
                    Some(BillingError::Detail { status, message }) => {
                        (message.as_str(), *status == 402)
                    }
                    None => ("", false),
                };
                let exhausted =
                    |s: &str| s.to_ascii_lowercase().contains("usage balance exhausted");
                if (code
                    || event.status == 402
                    || event.ctx.status == 402
                    || event.msg.contains("402")
                    || error.contains("402"))
                    && (exhausted(&event.msg) || exhausted(error))
                {
                    let (window, resets_at) = match &period {
                        Some((name, end)) if end > &observed_at => {
                            (name.clone(), Some(end.clone()))
                        }
                        _ => ("weekly".into(), None),
                    };
                    rows.push(super::Quota {
                        agent: "Grok".into(),
                        window,
                        used_pct: 100.,
                        resets_at,
                        observed_at,
                        source: "unified.402".into(),
                        unavailable_since: None,
                        probe_failed_at: None,
                    });
                }
            }
        })?;
        Ok(rows)
    }

    fn scan(&self, home: &Path, since: Option<DateTime<Utc>>) -> io::Result<Report> {
        let mut report = Report::default();
        let root = home.join("sessions");
        match root.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(report),
            Ok(m) if !m.is_dir() => return Err(io::Error::other("expected sessions directory")),
            result => {
                result?;
            }
        }
        let mut paths = Vec::new();
        for project in fs::read_dir(root)? {
            let project = project?;
            if project.file_type()?.is_dir() {
                for dir in fs::read_dir(project.path())? {
                    let dir = dir?;
                    if dir.file_type()?.is_dir() {
                        paths.push(dir.path());
                    }
                }
            }
        }
        paths.sort();
        let mut seen = HashSet::new();
        for path in paths {
            let Some(id) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if seen.contains(id) {
                continue;
            }
            let mut log = Log::default();
            if let Some(file) = regular(&path.join("events.jsonl"))? {
                read_lines(BufReader::new(file), &mut report, |row, report| {
                    log.event(id, &row, report)
                })?;
            }
            if let Some(file) = regular(&path.join("usage.json"))? {
                const LIMIT: u64 = 8 * 1024 * 1024;
                let mut bytes = Vec::new();
                file.take(LIMIT + 1).read_to_end(&mut bytes)?;
                if bytes.len() as u64 > LIMIT || log.snapshot(id, &bytes, &mut report).is_none() {
                    report.malformed += 1;
                }
            }
            if let Some(session) = log.finish(id, since) {
                seen.insert(id.to_owned());
                report.sessions.push(session);
            }
        }
        Ok(report)
    }
}

fn regular(path: &Path) -> io::Result<Option<File>> {
    match path.symlink_metadata() {
        Ok(m) if m.is_file() => File::open(path).map(Some),
        Ok(_) => Ok(None),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[derive(Default)]
struct Log {
    turns: BTreeMap<u64, Record>,
    active: Option<u64>,
    run_id: Option<String>,
}

#[derive(Default)]
struct Record {
    span: Span,
    model: Option<String>,
    usage: Usage,
}

fn timestamp(v: &Value) -> Option<DateTime<Utc>> {
    v.as_str()?.parse().ok()
}

pub(crate) fn log_usage(text: &str) -> Option<Usage> {
    let root: Value = serde_json::from_str(text).ok()?;
    let id = root["sessionId"].as_str()?;
    let mut log = Log::default();
    log.read_turns(&root, &mut Report::default())?;
    Some(log.finish(id, None)?.totals())
}

impl Log {
    fn event(&mut self, id: &str, row: &Value, report: &mut Report) -> Option<()> {
        match row["type"].as_str()? {
            "turn_started" => {
                if row["session_id"].as_str()? != id {
                    return None;
                }
                let start = timestamp(&row["ts"])?;
                // Events are zero-based, usage snapshots are one-based.
                let number = row["turn_number"].as_u64()?.checked_add(1)?;
                let record = self.turns.entry(number).or_default();
                record.span.start = Some(start);
                record.model = label(&row["model_id"]);
                self.active = Some(number);
                self.run_id = self.run_id.take().or_else(|| label(&row["run_id"]));
            }
            "turn_ended" => {
                let end = timestamp(&row["ts"])?;
                self.turns.get_mut(&self.active.take()?)?.span.end = Some(end);
            }
            _ => report.unknown += 1,
        }
        Some(())
    }

    fn snapshot(&mut self, id: &str, bytes: &[u8], report: &mut Report) -> Option<()> {
        let root: Value = serde_json::from_slice(bytes).ok()?;
        if root["sessionId"].as_str()? != id {
            return None;
        }
        self.read_turns(&root, report)
    }

    fn read_turns(&mut self, root: &Value, report: &mut Report) -> Option<()> {
        let turns = root["turns"].as_array()?;
        self.run_id = label(&root["runId"]).or_else(|| self.run_id.take());
        // The session and model breakdowns repeat the same token counts.
        for row in turns {
            if self.update(row).is_none() {
                report.malformed += 1;
            }
        }
        Some(())
    }

    fn update(&mut self, row: &Value) -> Option<()> {
        let number = row["turnNumber"].as_u64().filter(|n| *n > 0)?;
        let end = timestamp(&row["endedAt"])?;
        let counter = |key: &str| match &row[key] {
            Value::Null => Some(None),
            n => n.as_u64().map(Some),
        };
        let cached = counter("cachedReadTokens")?;
        let usage = Usage {
            input_tokens: match (counter("inputTokens")?, cached) {
                (Some(total), Some(hits)) => Some(total.checked_sub(hits)?),
                _ => None,
            },
            cached_input_tokens: cached,
            output_tokens: counter("outputTokens")?,
            reasoning_output_tokens: counter("reasoningTokens")?,
        };
        let record = self.turns.entry(number).or_default();
        record.span.end = Some(end);
        if let Some(model) = label(&row["primaryModelId"]) {
            record.model = Some(model);
        }
        record.usage = usage;
        Some(())
    }

    fn finish(self, id: &str, since: Option<DateTime<Utc>>) -> Option<Session> {
        let span = Span {
            start: self.turns.first_key_value()?.1.span.start,
            end: self.turns.last_key_value()?.1.span.end,
        };
        let turns: Vec<_> = self
            .turns
            .into_iter()
            .filter(|(_, r)| r.span.end.or(r.span.start) >= since)
            .map(|(n, r)| Turn {
                reported: None,
                turn_id: Some(n.to_string()),
                model: r.model,
                effort: None,
                usage: r.usage,
            })
            .collect();
        (!turns.is_empty()).then(|| Session {
            summary: None,
            session_id: Some(id.to_owned()),
            run_id: self.run_id,
            span: Some(span),
            turns,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("aeon-T326-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn timestamp_rfc3339_string_gives_exact_value() {
        let parsed = timestamp(&serde_json::json!("2026-01-01T00:00:01Z")).unwrap();
        assert_eq!(
            parsed,
            "2026-01-01T00:00:01Z".parse::<DateTime<Utc>>().unwrap()
        );
        assert_eq!(parsed.timestamp(), 1_767_225_601);
        assert_eq!(
            timestamp(&serde_json::json!("2026-01-01T01:00:01+01:00")),
            Some(parsed)
        );
    }

    #[test]
    fn timestamp_non_string_and_bad_string_give_none() {
        assert_eq!(timestamp(&serde_json::json!(42)), None);
        assert_eq!(timestamp(&serde_json::json!(null)), None);
        assert_eq!(timestamp(&serde_json::json!(true)), None);
        assert_eq!(timestamp(&serde_json::json!("not-a-timestamp")), None);
        assert_eq!(timestamp(&serde_json::json!("")), None);
        assert_eq!(timestamp(&serde_json::json!("2026-13-01T00:00:01Z")), None);
    }

    #[test]
    fn regular_file_gives_ok_some_with_contents() {
        use std::io::Read as _;

        let dir = TempDir::new("regular-file");
        let path = dir.path().join("events.jsonl");
        fs::write(&path, b"hello\n").unwrap();
        let mut file = regular(&path).unwrap().expect("regular file");
        let mut contents = Vec::new();
        file.read_to_end(&mut contents).unwrap();
        assert_eq!(contents, b"hello\n");
    }

    #[test]
    fn regular_directory_gives_ok_none() {
        let dir = TempDir::new("regular-directory");
        let subdir = dir.path().join("subdir");
        fs::create_dir(&subdir).unwrap();
        assert!(matches!(regular(&subdir), Ok(None)));
        assert!(matches!(regular(dir.path()), Ok(None)));
    }

    #[test]
    fn regular_missing_path_gives_ok_none() {
        let dir = TempDir::new("regular-missing");
        let missing = dir.path().join("missing.jsonl");
        assert!(matches!(regular(&missing), Ok(None)));
        let missing_nested = dir.path().join("nope").join("missing.jsonl");
        assert!(matches!(regular(&missing_nested), Ok(None)));
    }

    #[test]
    fn partial_usage_survives_invalid_duplicate() {
        let mut log = Log::default();
        let mut report = Report::default();
        log.snapshot(
            "example",
            br#"{"sessionId":"example","runId":"run-a","turns":[
            {"turnNumber":1,"endedAt":"2026-01-01T00:00:01Z","inputTokens":10,"outputTokens":3},
            {"turnNumber":1,"endedAt":"2026-01-01T00:00:01Z","inputTokens":1,"cachedReadTokens":2}
        ]}"#,
            &mut report,
        )
        .unwrap();
        let session = log.finish("example", None).unwrap();
        assert_eq!(report.malformed, 1);
        assert_eq!(session.run_id.as_deref(), Some("run-a"));
        assert_eq!(session.totals().input_tokens, None);
        assert_eq!(session.totals().output_tokens, Some(3));
        assert_eq!(session.totals().reasoning_output_tokens, None);
    }
}
