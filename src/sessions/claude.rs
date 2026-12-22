// SPDX-License-Identifier: BSD-3-Clause
use super::{Report, Session, SessionAdapter, Turn, Usage, label, read_lines};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};

pub struct Claude;

impl Claude {
    pub fn home() -> io::Result<PathBuf> {
        std::env::var_os("CLAUDE_CONFIG_DIR")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|p| p.join(".claude")))
            .ok_or_else(|| io::Error::other("cannot locate Claude home"))
    }
}

impl SessionAdapter for Claude {
    fn scan(&self, home: &Path, since: Option<DateTime<Utc>>) -> io::Result<Report> {
        let mut report = Report::default();
        let root = home.join("projects");
        match root.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(report),
            Ok(m) if !m.is_dir() => return Err(io::Error::other("expected projects directory")),
            result => {
                result?;
            }
        }
        let mut paths = Vec::new();
        for project in fs::read_dir(root)? {
            let project = project?;
            if !project.file_type()?.is_dir() {
                continue;
            }
            for entry in fs::read_dir(project.path())? {
                let entry = entry?;
                if entry.file_type()?.is_file()
                    && entry.path().extension().is_some_and(|ext| ext == "jsonl")
                {
                    paths.push(entry.path());
                }
            }
        }
        paths.sort();
        let mut sessions = HashMap::new();
        let mut run_ids = HashMap::new();
        for path in paths {
            let reader = BufReader::new(fs::File::open(path)?);
            read_lines(reader, &mut report, |row, report| {
                if row["type"].as_str()? != "assistant" {
                    report.unknown += 1;
                    return Some(());
                }
                let id = label(&row["sessionId"])?;
                let time = DateTime::parse_from_rfc3339(row["timestamp"].as_str()?)
                    .ok()?
                    .to_utc();
                let message = &row["message"];
                let turn = Turn {
                    reported: None,
                    turn_id: label(&message["id"]).or_else(|| label(&row["uuid"])),
                    model: label(&message["model"]),
                    effort: None,
                    usage: counters(&message["usage"])?,
                };
                if let Some(run) = label(&row["run_id"]).or_else(|| label(&row["runId"])) {
                    run_ids.entry(id.clone()).or_insert(run);
                }
                if since.is_some_and(|start| time < start) {
                    return Some(());
                }

                let (index, turns) = sessions.entry(id.clone()).or_insert_with(|| {
                    report.sessions.push(Session {
                        summary: None,
                        span: None,
                        session_id: Some(id.clone()),
                        run_id: None,
                        turns: Vec::new(),
                    });
                    (report.sessions.len() - 1, HashMap::new())
                });
                let session = &mut report.sessions[*index];
                if session.run_id.is_none() {
                    session.run_id = run_ids.remove(&id);
                }
                // Claude can write multiple content blocks with the same message ID.
                // Keep the latest usage snapshot at the original turn position.
                if let Some(id) = &turn.turn_id {
                    let pos = *turns.entry(id.clone()).or_insert(session.turns.len());
                    if pos < session.turns.len() {
                        session.turns[pos] = turn;
                        return Some(());
                    }
                }
                session.turns.push(turn);
                Some(())
            })?;
        }
        Ok(report)
    }
}

pub(crate) fn counters(v: &Value) -> Option<Usage> {
    let number = |key: &str| match &v[key] {
        Value::Null => Some(None),
        n => n.as_u64().map(Some),
    };
    // New cache entries are charged on the fresh side, only hits are reused.
    let input_tokens = match (
        number("input_tokens")?,
        number("cache_creation_input_tokens")?,
    ) {
        (Some(input), Some(writes)) => Some(input.checked_add(writes)?),
        _ => None,
    };
    let usage = Usage {
        input_tokens,
        cached_input_tokens: number("cache_read_input_tokens")?,
        output_tokens: number("output_tokens")?,
        reasoning_output_tokens: None,
    };
    (usage != Usage::default()).then_some(usage)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_tokens_sums_input_and_cache_creation() {
        let v = serde_json::json!({"input_tokens": 2, "cache_creation_input_tokens": 3});
        let usage = counters(&v).expect("usage");
        assert_eq!(usage.input_tokens, Some(5));
        assert_eq!(usage.cached_input_tokens, None);
        assert_eq!(usage.output_tokens, None);
        assert_eq!(usage.reasoning_output_tokens, None);
    }

    #[test]
    fn cache_read_maps_to_cached_input_tokens() {
        let v = serde_json::json!({"cache_read_input_tokens": 7});
        let usage = counters(&v).expect("usage");
        assert_eq!(usage.input_tokens, None);
        assert_eq!(usage.cached_input_tokens, Some(7));
        assert_eq!(usage.output_tokens, None);
        assert_eq!(usage.reasoning_output_tokens, None);
    }

    #[test]
    fn null_input_tokens_gives_none() {
        let v = serde_json::json!({"input_tokens": null, "cache_read_input_tokens": 4});
        let usage = counters(&v).expect("usage");
        assert_eq!(usage.input_tokens, None);
        assert_eq!(usage.cached_input_tokens, Some(4));
    }

    #[test]
    fn null_cache_creation_gives_input_tokens_none() {
        let v = serde_json::json!({
            "input_tokens": 5,
            "cache_creation_input_tokens": null,
            "cache_read_input_tokens": 1
        });
        let usage = counters(&v).expect("usage");
        assert_eq!(usage.input_tokens, None);
        assert_eq!(usage.cached_input_tokens, Some(1));
    }

    #[test]
    fn missing_cache_creation_gives_input_tokens_none() {
        let v = serde_json::json!({"input_tokens": 5, "cache_read_input_tokens": 1});
        let usage = counters(&v).expect("usage");
        assert_eq!(usage.input_tokens, None);
        assert_eq!(usage.cached_input_tokens, Some(1));
    }

    #[test]
    fn non_integer_input_tokens_gives_none() {
        let v = serde_json::json!({"input_tokens": "many", "cache_read_input_tokens": 2});
        assert!(counters(&v).is_none());
    }

    #[test]
    fn all_null_or_empty_object_gives_none() {
        assert!(counters(&serde_json::json!({})).is_none());
        let v = serde_json::json!({
            "input_tokens": null,
            "cache_creation_input_tokens": null,
            "cache_read_input_tokens": null,
            "output_tokens": null
        });
        assert!(counters(&v).is_none());
    }

    #[test]
    fn checked_add_overflow_gives_none() {
        let v = serde_json::json!({"input_tokens": u64::MAX, "cache_creation_input_tokens": 1});
        assert!(counters(&v).is_none());
    }
}
