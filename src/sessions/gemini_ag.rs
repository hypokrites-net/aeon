// SPDX-License-Identifier: BSD-3-Clause
//! Antigravity dispatches expose run totals and independent plan readings.
//! Gemini CLI chat files belong to a different client.
use super::{Report, Session, SessionAdapter, Span, Summary, Usage, label};
use crate::ledger::Replay;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, BufReader},
    path::Path,
};

pub struct GeminiAg;

use crate::agents::is_antigravity as is_gemini;

fn time(v: &Value) -> Option<DateTime<Utc>> {
    v.as_str()?.parse().ok()
}

fn summary(row: &Value) -> Option<Summary> {
    let tokens = &row["tokens"];
    if !tokens.is_null() && !tokens.is_object() {
        return None;
    }
    for key in ["in", "fresh_in", "cached_in", "out", "reasoning"] {
        if !tokens[key].is_null() && !tokens[key].is_u64() {
            return None;
        }
    }
    // Footer input has no documented cache convention. Preserve it unsplit.
    Some(Summary {
        model: label(&row["model"]),
        prompt_tokens: tokens["in"].as_u64(),
        usage: Usage {
            input_tokens: tokens["fresh_in"].as_u64(),
            cached_input_tokens: tokens["cached_in"].as_u64(),
            output_tokens: tokens["out"].as_u64(),
            reasoning_output_tokens: tokens["reasoning"].as_u64(),
        },
    })
}

impl SessionAdapter for GeminiAg {
    fn scan(&self, home: &Path, since: Option<DateTime<Utc>>) -> io::Result<Report> {
        let mut replay = Replay::default();
        for file in crate::ledger::source::live(home)? {
            if !file.linked && file.name != "records/cli-updates.jsonl" {
                replay.append(BufReader::new(file.open()?))?;
            }
        }
        let mut ledger = replay.finish();
        crate::ledger::newest::merge_ledger(&mut ledger, home);
        let mut report = Report {
            malformed: ledger.malformed,
            unknown: ledger.unknown,
            ..Report::default()
        };
        for (pool, readings) in ledger.probes {
            if !is_gemini(&pool.agent) {
                continue;
            }
            for r in readings {
                let Some(ts) = time(&r["observed_at"]).or_else(|| time(&r["ts"])) else {
                    report.malformed += 1;
                    continue;
                };
                if !matches!(pool.window.as_str(), "weekly" | "5h") {
                    report.unknown += 1;
                    continue;
                }
                if !r["used_pct"]
                    .as_f64()
                    .is_some_and(|n| (0.0..=100.0).contains(&n))
                {
                    report.malformed += 1;
                    continue;
                }
                if since.is_none_or(|cut| ts >= cut) {
                    report
                        .probes
                        .entry(pool.agent.clone())
                        .or_default()
                        .push(json!({
                            "window":pool.window,"used_pct":r["used_pct"],"ts":ts.to_rfc3339(),
                            "resets_at":time(&r["resets_at"]).map(|t|t.to_rfc3339()),
                            "run_id":super::field(label(&r["run_id"]))
                        }));
                }
            }
        }
        // Dispatch continues even when ledger writes fail. The files carry
        // no event timestamp, so they cannot satisfy a cutoff on their own.
        let mut logs = if since.is_none() {
            super::dispatch_logs(home, "gemini-ag-")?
        } else {
            Default::default()
        };
        for (id, run) in ledger.runs {
            let paths = logs.remove(&id);
            let start = run.get("start").unwrap_or(&Value::Null);
            let end = run.get("end").unwrap_or(&Value::Null);
            let row = if end.is_null() { start } else { end };
            if !row["agent"].as_str().is_some_and(is_gemini) {
                continue;
            }
            let span = Span {
                start: time(&start["ts"]),
                end: time(&end["ts"]),
            };
            let (Some(ts), Some(mut totals)) = (time(&row["ts"]), summary(row)) else {
                report.malformed += 1;
                continue;
            };
            if id.len() > 256 || id.chars().any(char::is_control) {
                report.malformed += 1;
                continue;
            }
            if since.is_some_and(|cut| ts < cut) {
                continue;
            }
            if end.is_null()
                && let Some([Some(path), _]) = paths
            {
                totals = footer(&path, &id, &mut report)?;
            }
            totals.model = totals.model.or_else(|| label(&start["model"]));
            report.sessions.push(Session {
                summary: Some(totals),
                span: Some(span),
                session_id: None,
                run_id: Some(id),
                turns: vec![],
            });
        }
        for (id, [path, _]) in logs {
            let totals = match path {
                Some(path) => footer(&path, &id, &mut report)?,
                None => Summary::default(),
            };
            report.sessions.push(Session {
                summary: Some(totals),
                span: Some(Span::default()),
                session_id: None,
                run_id: Some(id),
                turns: vec![],
            });
        }
        Ok(report)
    }
}

// Only a complete footer matching this dispatch can supply counts.
fn footer(path: &Path, id: &str, report: &mut Report) -> io::Result<Summary> {
    let mut active = false;
    let mut agent = false;
    let mut matched = false;
    let mut totals = Summary::default();
    let mut result = Summary::default();
    super::read_records(
        BufReader::new(File::open(path)?),
        report,
        |bytes, report| {
            let line = std::str::from_utf8(bytes).ok()?.trim();
            match line {
                "---agent-footer---" => {
                    active = true;
                    agent = false;
                    matched = false;
                    totals = Summary::default();
                }
                _ if !active => {}
                "---end-footer---" => {
                    active = false;
                    if agent && matched {
                        result = std::mem::take(&mut totals);
                    } else {
                        return None;
                    }
                }
                _ => {
                    let (key, value) = line.split_once(':')?;
                    let value = value.trim();
                    let count = || {
                        if value == "unknown" {
                            Some(None)
                        } else {
                            value.parse::<u64>().ok().map(Some)
                        }
                    };
                    match key {
                        "agent" => agent = is_gemini(value),
                        "run_id" => matched = value == id,
                        "tokens_in" => totals.prompt_tokens = count()?,
                        "tokens_out" => totals.usage.output_tokens = count()?,
                        "tokens_reasoning" => totals.usage.reasoning_output_tokens = count()?,
                        "task" | "exit" | "files_changed" => {}
                        _ => report.unknown += 1,
                    }
                }
            }
            Some(())
        },
    )?;
    report.malformed += usize::from(active);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    /// What lies in another place is not this ledger.
    #[cfg(unix)]
    #[test]
    fn records_behind_a_link_are_not_scanned() {
        let home = crate::scratch::test_dir("gemini-linked");
        let dir = crate::store::ledger_dir(&home);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(home.join("other.jsonl"), "no record\n").unwrap();
        std::os::unix::fs::symlink(home.join("other.jsonl"), dir.join("a.jsonl")).unwrap();
        assert_eq!(GeminiAg.scan(&home, None).unwrap().malformed, 0);
        std::fs::write(dir.join("b.jsonl"), "no record\n").unwrap();
        assert_eq!(GeminiAg.scan(&home, None).unwrap().malformed, 1);
    }

    #[test]
    fn is_gemini_accepts_its_agents() {
        assert!(is_gemini("Gemini-AG"));
        assert!(is_gemini("Gemini-GPT"));
    }

    #[test]
    fn is_gemini_rejects_other_agents() {
        for name in ["Codex", "Grok", "Claude", "DeepSeek-OR", "GLM-OR"] {
            assert!(!is_gemini(name), "{name}");
        }
    }

    #[test]
    fn time_parses_rfc3339_exactly() {
        let expected = Utc.with_ymd_and_hms(2026, 12, 17, 10, 30, 5).unwrap();
        assert_eq!(time(&json!("2026-12-17T10:30:05Z")), Some(expected));
        assert_eq!(time(&json!("2026-12-17T12:30:05+02:00")), Some(expected));
        let frac = time(&json!("2026-12-17T10:30:05.250Z")).unwrap();
        assert_eq!(frac.timestamp(), expected.timestamp());
        assert_eq!(frac.timestamp_subsec_millis(), 250);
    }

    #[test]
    fn time_rejects_numbers_and_bad_strings() {
        assert_eq!(time(&json!(0)), None);
        assert_eq!(time(&json!(null)), None);
        assert_eq!(time(&json!("123")), None);
        assert_eq!(time(&json!("not a timestamp")), None);
        assert_eq!(time(&json!("")), None);
    }

    #[test]
    fn summary_maps_a_full_row() {
        let row = json!({
            "model": "test-model",
            "tokens": {
                "in": 1000,
                "fresh_in": 600,
                "cached_in": 400,
                "out": 200
            }
        });
        let s = summary(&row).unwrap();
        assert_eq!(s.model.as_deref(), Some("test-model"));
        assert_eq!(s.prompt_tokens, Some(1000));
        assert_eq!(s.usage.input_tokens, Some(600));
        assert_eq!(s.usage.cached_input_tokens, Some(400));
        assert_eq!(s.usage.output_tokens, Some(200));
        assert_eq!(s.usage.reasoning_output_tokens, None);
    }

    #[test]
    fn summary_defaults_for_missing_fields() {
        let s = summary(&json!({})).unwrap();
        assert!(s.model.is_none());
        assert_eq!(s.prompt_tokens, None);
        assert_eq!(s.usage.input_tokens, None);
        assert_eq!(s.usage.cached_input_tokens, None);
        assert_eq!(s.usage.output_tokens, None);

        // Null or absent token fields stay unset instead of failing the row.
        let s = summary(&json!({"tokens": null})).unwrap();
        assert_eq!(s.prompt_tokens, None);
        assert_eq!(s.usage.output_tokens, None);

        let s = summary(&json!({"tokens": {"in": 10, "out": 4}})).unwrap();
        assert_eq!(s.prompt_tokens, Some(10));
        assert_eq!(s.usage.input_tokens, None);
        assert_eq!(s.usage.cached_input_tokens, None);
        assert_eq!(s.usage.output_tokens, Some(4));

        // A wrong-typed model drops only the label; the row stays usable.
        let s = summary(&json!({"model": 7, "tokens": {"in": 2}})).unwrap();
        assert!(s.model.is_none());
        assert_eq!(s.prompt_tokens, Some(2));
    }

    #[test]
    fn summary_rejects_wrong_typed_token_fields() {
        for row in [
            json!({"tokens": 5}),
            json!({"tokens": "x"}),
            json!({"tokens": true}),
            json!({"tokens": []}),
            json!({"tokens": {"in": "many"}}),
            json!({"tokens": {"in": -1}}),
            json!({"tokens": {"in": 1.5}}),
            json!({"tokens": {"fresh_in": false}}),
            json!({"tokens": {"cached_in": {}}}),
            json!({"tokens": {"out": []}}),
        ] {
            assert!(summary(&row).is_none(), "{row}");
        }
    }

    #[test]
    fn summary_ignores_unknown_token_keys() {
        let s = summary(&json!({"tokens": {"in": 3, "extra": "ignored"}})).unwrap();
        assert_eq!(s.prompt_tokens, Some(3));
    }

    #[test]
    fn summary_handles_no_usage() {
        let row = json!({"model": "test"});
        let s = summary(&row).unwrap();
        assert!(s.prompt_tokens.is_none());
        assert!(s.usage.output_tokens.is_none());
    }

    #[test]
    fn summary_handles_reasoning_tokens() {
        let row = json!({
            "model": "test",
            "tokens": {
                "in": 100,
                "out": 50,
                "reasoning": 30
            }
        });
        let s = summary(&row).unwrap();
        assert_eq!(s.usage.output_tokens, Some(50));
        assert_eq!(s.usage.reasoning_output_tokens, Some(30));
    }

    #[test]
    fn footer_handles_edge_cases() {
        let dir = crate::scratch::test_dir("t545");
        let tmp = |name: &str| dir.join(format!("{name}.log"));

        // Empty file
        let p = tmp("empty");
        std::fs::write(&p, "").unwrap();
        let mut report = Report::default();
        let s = footer(&p, "id", &mut report).unwrap();
        assert!(s.prompt_tokens.is_none());
        let _ = std::fs::remove_file(p);

        // Truncated last line (footer marker)
        let p = tmp("truncated");
        std::fs::write(
            &p,
            "---agent-footer---\nagent: Gemini-AG\nrun_id: id\ntokens_in: 100\n---end-footer-",
        )
        .unwrap();
        let mut report = Report::default();
        let s = footer(&p, "id", &mut report).unwrap();
        assert!(s.prompt_tokens.is_none());
        assert!(report.malformed > 0);
        let _ = std::fs::remove_file(p);

        // Reasoning tokens
        let p = tmp("reasoning");
        std::fs::write(&p, "---agent-footer---\nagent: Gemini-AG\nrun_id: id\ntokens_in: 100\ntokens_out: 50\ntokens_reasoning: 30\n---end-footer---").unwrap();
        let mut report = Report::default();
        let s = footer(&p, "id", &mut report).unwrap();
        assert_eq!(s.usage.output_tokens, Some(50));
        assert_eq!(s.usage.reasoning_output_tokens, Some(30));
        let _ = std::fs::remove_file(p);
    }
}
