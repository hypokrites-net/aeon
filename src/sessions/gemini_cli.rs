// SPDX-License-Identifier: BSD-3-Clause
//! Gemini CLI project chat records: `tmp/<project>/chats/*.jsonl` under the
//! Gemini home, one record per line, per-message token fields.
//!
//! Version 1 rows carry `tokens` {input, cached, output, thoughts}; version 2
//! rows carry `message.usageMetadata` with the Gemini API field names. Both
//! report input including cache hits, so the fresh side is input - cached.
//! Rows of other versions are counted as unknown, never guessed at.
use super::{Report, Session, SessionAdapter, Turn, Usage, entries, label, read_lines};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};

pub struct GeminiCli;

impl GeminiCli {
    pub fn home() -> io::Result<PathBuf> {
        std::env::var_os("GEMINI_CLI_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|p| p.join(".gemini")))
            .ok_or_else(|| io::Error::other("cannot locate Gemini CLI home"))
    }
}

/// A counter: absent or null is unknown, anything but an integer is malformed.
fn number(v: &Value) -> Option<Option<u64>> {
    match v {
        Value::Null => Some(None),
        n => n.as_u64().map(Some),
    }
}

fn usage(input: &Value, cached: &Value, output: &Value, thoughts: &Value) -> Option<Usage> {
    let input = number(input)?;
    let cached = number(cached)?;
    let input_tokens = match (input, cached) {
        (Some(i), Some(c)) => Some(i.checked_sub(c)?),
        _ => None,
    };
    Some(Usage {
        input_tokens,
        cached_input_tokens: cached,
        output_tokens: number(output)?,
        reasoning_output_tokens: number(thoughts)?,
    })
}

struct Row {
    session: String,
    time: DateTime<Utc>,
    turn: Turn,
}

/// None: malformed. Some(None): a known row without a model turn or an unknown version.
fn parse(row: &Value) -> Option<Option<Row>> {
    let (message, model, tokens) = match row["version"].as_u64() {
        Some(1) => {
            if row["type"].as_str()? != "gemini" {
                return Some(None);
            }
            let t = &row["tokens"];
            if !t.is_null() && !t.is_object() {
                return None;
            }
            (
                row,
                &row["model"],
                usage(&t["input"], &t["cached"], &t["output"], &t["thoughts"])?,
            )
        }
        Some(2) => {
            let m = &row["message"];
            if m["role"].as_str()? != "model" {
                return Some(None);
            }
            let t = &m["usageMetadata"];
            if !t.is_null() && !t.is_object() {
                return None;
            }
            (
                m,
                &m["modelVersion"],
                usage(
                    &t["promptTokenCount"],
                    &t["cachedContentTokenCount"],
                    &t["candidatesTokenCount"],
                    &t["thoughtsTokenCount"],
                )?,
            )
        }
        _ => return Some(None),
    };
    let time = DateTime::parse_from_rfc3339(row["timestamp"].as_str()?)
        .ok()?
        .to_utc();
    Some(Some(Row {
        session: label(&row["sessionId"])?,
        time,
        turn: Turn {
            reported: None,
            turn_id: label(&message["id"]),
            model: label(model),
            effort: None,
            usage: tokens,
        },
    }))
}

impl SessionAdapter for GeminiCli {
    fn scan(&self, home: &Path, since: Option<DateTime<Utc>>) -> io::Result<Report> {
        let mut report = Report::default();
        let mut paths = Vec::new();
        for project in entries(&home.join("tmp"), true)? {
            for path in entries(&project.join("chats"), false)? {
                if path.extension().is_some_and(|e| e == "jsonl") {
                    paths.push(path);
                }
            }
        }
        let mut sessions: HashMap<String, usize> = HashMap::new();
        let mut seen: HashSet<(String, String)> = HashSet::new();
        for path in paths {
            let reader = BufReader::new(File::open(path)?);
            read_lines(reader, &mut report, |value, report| {
                let Some(row) = parse(&value)? else {
                    report.unknown += 1;
                    return Some(());
                };
                if since.is_some_and(|start| row.time < start) {
                    return Some(());
                }
                // Rotated files repeat messages; a message ID counts once per session.
                if let Some(id) = &row.turn.turn_id
                    && !seen.insert((row.session.clone(), id.clone()))
                {
                    return Some(());
                }
                let index = *sessions.entry(row.session.clone()).or_insert_with(|| {
                    report.sessions.push(Session {
                        summary: None,
                        span: None,
                        session_id: Some(row.session.clone()),
                        run_id: None,
                        turns: Vec::new(),
                    });
                    report.sessions.len() - 1
                });
                report.sessions[index].turns.push(row.turn);
                Some(())
            })?;
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    fn v1() -> Value {
        json!({
            "version": 1, "type": "gemini", "sessionId": "alpha", "id": "shared",
            "model": "first", "timestamp": "2026-12-20T10:30:00-02:00",
            "tokens": {"input": 23, "cached": 8, "output": 5, "thoughts": 2}
        })
    }

    fn v2() -> Value {
        json!({
            "version": 2, "sessionId": "beta", "timestamp": "2026-12-20T12:31:00Z",
            "message": {
                "role": "model", "id": "shared", "modelVersion": "second",
                "usageMetadata": {
                    "promptTokenCount": u64::MAX, "cachedContentTokenCount": u64::MAX,
                    "candidatesTokenCount": 0, "thoughtsTokenCount": 13
                }
            }
        })
    }

    #[test]
    fn home_uses_environment_or_default() {
        let override_path = std::env::var_os("GEMINI_CLI_HOME").filter(|s| !s.is_empty());
        match override_path
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|path| path.join(".gemini")))
        {
            Some(expected) => assert_eq!(GeminiCli::home().unwrap(), expected),
            None => assert_eq!(GeminiCli::home().unwrap_err().kind(), io::ErrorKind::Other),
        }
    }

    #[test]
    fn parses_both_versions_and_unsigned_boundaries() {
        for (fixture, session, model, time, counters) in [
            (
                v1(),
                "alpha",
                "first",
                "2026-12-20T12:30:00+00:00",
                [15, 8, 5, 2],
            ),
            (
                v2(),
                "beta",
                "second",
                "2026-12-20T12:31:00+00:00",
                [0, u64::MAX, 0, 13],
            ),
        ] {
            let row = parse(&fixture).unwrap().unwrap();
            assert_eq!(row.session, session);
            assert_eq!(row.time.to_rfc3339(), time);
            assert_eq!(row.turn.model.as_deref(), Some(model));
            assert_eq!(row.turn.turn_id.as_deref(), Some("shared"));
            let usage = row.turn.usage;
            assert_eq!(
                [
                    usage.input_tokens,
                    usage.cached_input_tokens,
                    usage.output_tokens,
                    usage.reasoning_output_tokens
                ],
                counters.map(Some)
            );
        }
    }

    #[test]
    fn handles_missing_counters_and_label_boundaries() {
        let mut fixture = v1();
        fixture["tokens"] = json!({"input": 23, "thoughts": null, "output": 7});
        fixture["sessionId"] = json!("\u{e9}".repeat(128));
        fixture["id"] = json!("");
        fixture["model"] = json!("model\n");
        let row = parse(&fixture).unwrap().unwrap();
        assert_eq!(row.session.len(), 256);
        assert!(row.turn.turn_id.is_none());
        assert!(row.turn.model.is_none());
        let usage = row.turn.usage;
        assert_eq!(usage.input_tokens, None);
        assert_eq!(usage.cached_input_tokens, None);
        assert_eq!(usage.output_tokens, Some(7));
        assert_eq!(usage.reasoning_output_tokens, None);

        fixture["sessionId"] = json!("x".repeat(257));
        assert!(parse(&fixture).is_none());

        // A turn without counters is still a turn.
        let mut fixture = v1();
        fixture["tokens"] = Value::Null;
        let usage = parse(&fixture).unwrap().unwrap().turn.usage;
        assert_eq!((usage.input_tokens, usage.output_tokens), (None, None));

        let mut fixture = v2();
        fixture["message"]
            .as_object_mut()
            .unwrap()
            .remove("usageMetadata");
        let usage = parse(&fixture).unwrap().unwrap().turn.usage;
        assert_eq!(
            [
                usage.input_tokens,
                usage.cached_input_tokens,
                usage.output_tokens,
                usage.reasoning_output_tokens
            ],
            [None; 4]
        );
    }

    #[test]
    fn rejects_malformed_rows_and_skips_unknown_rows() {
        for bad in [json!(-1), json!(1.5), json!("12"), json!(true), json!([])] {
            let mut fixture = v2();
            fixture["message"]["usageMetadata"]["thoughtsTokenCount"] = bad;
            assert!(parse(&fixture).is_none());
        }
        for (field, bad) in [
            ("tokens", json!([])),
            ("tokens", json!({"input": 7, "cached": 8})),
            ("timestamp", json!("invalid")),
            ("type", json!(false)),
            ("sessionId", json!("")),
        ] {
            let mut fixture = v1();
            fixture[field] = bad;
            assert!(parse(&fixture).is_none(), "{field}");
        }
        for fixture in [
            json!({}),
            json!({"version": 3}),
            json!({"version": 1, "type": "user"}),
            json!({"version": 2, "message": {"role": "user"}}),
            json!({"version": 1, "type": "info"}),
            json!({"version": 2, "message": {"role": "system"}}),
        ] {
            assert!(matches!(parse(&fixture), Some(None)));
        }
    }

    #[test]
    fn scan_filters_groups_and_deduplicates_records() -> io::Result<()> {
        let home = std::env::temp_dir().join(format!("aeon-gemini-cli-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir(&home)?;
        let result = (|| {
            let empty = GeminiCli.scan(&home, None)?;
            assert!(empty.sessions.is_empty());
            assert_eq!((empty.malformed, empty.unknown), (0, 0));

            let chats = home.join("tmp/project/chats");
            fs::create_dir_all(&chats)?;
            fs::create_dir(chats.join("directory.jsonl"))?;
            fs::write(chats.join("ignored.json"), "invalid")?;

            let mut earlier = v1();
            earlier["timestamp"] = json!("2026-12-20T12:29:59Z");
            earlier["model"] = json!("before-cutoff");
            let mut anonymous = v1();
            anonymous["id"] = Value::Null;
            let mut malformed = v2();
            malformed["message"]["usageMetadata"] = json!([]);
            fs::write(
                chats.join("a.jsonl"),
                format!(
                    "{earlier}\n{{\n{{\"version\":9}}\n{malformed}\n{}\n{anonymous}\n",
                    v1()
                ),
            )?;
            fs::write(
                chats.join("b.jsonl"),
                format!("{}\n{}\n{anonymous}", v1(), v2()),
            )?;

            let cutoff = "2026-12-20T12:30:00Z".parse::<DateTime<Utc>>().unwrap();
            let report = GeminiCli.scan(&home, Some(cutoff))?;
            assert_eq!((report.malformed, report.unknown), (2, 1));
            assert_eq!(report.sessions.len(), 2);
            let alpha = &report.sessions[0];
            assert_eq!(alpha.session_id.as_deref(), Some("alpha"));
            assert_eq!(alpha.turns.len(), 3);
            assert_eq!(alpha.turns[0].turn_id.as_deref(), Some("shared"));
            assert_eq!(alpha.turns[0].model.as_deref(), Some("first"));
            assert!(alpha.turns[1..].iter().all(|turn| turn.turn_id.is_none()));
            let beta = &report.sessions[1];
            assert_eq!(beta.session_id.as_deref(), Some("beta"));
            assert_eq!(beta.turns.len(), 1);
            assert_eq!(beta.turns[0].turn_id.as_deref(), Some("shared"));

            let unfiltered = GeminiCli.scan(&home, None)?;
            assert_eq!(
                unfiltered.sessions[0].turns[0].model.as_deref(),
                Some("before-cutoff")
            );
            Ok(())
        })();
        let cleanup = fs::remove_dir_all(home);
        result.and(cleanup)
    }
}
