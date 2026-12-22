// SPDX-License-Identifier: BSD-3-Clause
use super::{Report, Session, SessionAdapter, Turn, Usage, label, read_lines};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};

pub struct Codex;

impl Codex {
    pub fn home() -> io::Result<PathBuf> {
        std::env::var_os("CODEX_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|p| p.join(".codex")))
            .ok_or_else(|| io::Error::other("cannot locate Codex home"))
    }
}

// Codex stores rollout files directly or below YYYY/MM/DD.
pub(super) fn files(dir: &Path, depth: usize, paths: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() && depth < 3 {
            files(&entry.path(), depth + 1, paths)?;
        } else if kind.is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|s| s.starts_with("rollout-") && s.ends_with(".jsonl"))
        {
            paths.push(entry.path());
        }
    }
    Ok(())
}

pub(crate) type Readings = std::collections::BTreeMap<String, Option<(u64, u64)>>;

impl Codex {
    pub(crate) fn contexts(home: &Path, ids: &[&str]) -> Readings {
        let root = home.join("sessions");
        let mut paths = Vec::new();
        let mut readings = Readings::new();
        if !root.symlink_metadata().is_ok_and(|m| m.is_dir())
            || files(&root, 0, &mut paths).is_err()
        {
            return readings;
        }
        for path in paths {
            let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if !ids.iter().any(|id| !id.is_empty() && name.ends_with(id)) {
                continue;
            }
            if let Ok((id, reading)) = latest(&path)
                && ids.contains(&id.as_str())
            {
                // Ambiguous session copies cannot establish current occupancy.
                readings
                    .entry(id)
                    .and_modify(|r| *r = None)
                    .or_insert(reading);
            }
        }
        readings
    }
}

// Check the rollout identity, then bound work on each refresh to the last MiB.
// A missing window on a newer event invalidates the previous reading.
fn latest(path: &Path) -> io::Result<(String, Option<(u64, u64)>)> {
    use std::io::{Read, Seek, SeekFrom};
    const LIMIT: u64 = 1 << 20;
    let mut reader = BufReader::new(fs::File::open(path)?);
    let mut first = Vec::new();
    reader.by_ref().take(LIMIT).read_until(b'\n', &mut first)?;
    let meta: Value = serde_json::from_slice(&first)?;
    let id = label(&meta["payload"]["id"])
        .filter(|_| meta["type"] == "session_meta")
        .ok_or_else(|| io::Error::other("missing session identity"))?;
    let start = reader.get_ref().metadata()?.len().saturating_sub(LIMIT);
    if start > first.len() as u64 {
        reader.seek(SeekFrom::Start(start - 1))?;
        reader.by_ref().take(LIMIT).skip_until(b'\n')?;
    }
    let mut reading = None;
    read_lines(reader.take(LIMIT), &mut Report::default(), |row, _| {
        let p = &row["payload"];
        let info = &p["info"];
        if row["type"] == "event_msg" && p["type"] == "token_count" && !info.is_null() {
            reading = None;
            let last = &info["last_token_usage"];

            // Raw input already includes cached tokens, output includes reasoning.
            let used = last["total_tokens"].as_u64().or_else(|| {
                let usage = counters(last)?;
                usage.input_tokens?.checked_add(usage.output_tokens?)
            })?;
            reading = Some((used, info["model_context_window"].as_u64()?));
        }
        Some(())
    })?;
    Ok((id, reading))
}

impl SessionAdapter for Codex {
    fn quota(&self, home: &Path) -> io::Result<Vec<super::Quota>> {
        let root = home.join("sessions");
        let mut rows = Vec::new();
        if !root.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return Ok(rows);
        }
        let mut paths = Vec::new();
        files(&root, 0, &mut paths)?;
        paths.sort_by_cached_key(|p| {
            std::cmp::Reverse(p.metadata().and_then(|m| m.modified()).ok())
        });
        for path in paths.into_iter().take(4) {
            let Ok(file) = fs::File::open(path) else {
                continue;
            };
            super::quota_tail(file, |line| {
                if !line.windows(13).any(|w| w == b"\"rate_limits\"") {
                    return;
                }
                let Ok(v) = serde_json::from_slice::<Value>(line) else {
                    return;
                };
                let Some(at) = super::quota_time(&v["timestamp"]) else {
                    return;
                };
                let limits = v["payload"].get("rate_limits").unwrap_or(&v["rate_limits"]);
                for window in ["primary", "secondary"] {
                    let item = &limits[window];
                    if let Some(pct) = item["used_percent"]
                        .as_f64()
                        .filter(|n| (0.0..=100.0).contains(n))
                    {
                        rows.push(super::Quota {
                            agent: "Codex".into(),
                            window: window.into(),
                            used_pct: pct,
                            observed_at: at.clone(),
                            resets_at: super::quota_time(&item["resets_at"]),
                            source: "rollout.rate_limits".into(),
                            unavailable_since: None,
                            probe_failed_at: None,
                        });
                    }
                }
            })?;
        }
        Ok(rows)
    }

    fn scan(&self, home: &Path, since: Option<DateTime<Utc>>) -> io::Result<Report> {
        let mut report = Report::default();
        let mut paths = Vec::new();
        let root = home.join("sessions");
        match root.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(report),
            Ok(m) if !m.is_dir() => return Err(io::Error::other("expected sessions directory")),
            result => {
                result?;
            }
        }
        files(&root, 0, &mut paths)?;
        paths.sort();
        let mut seen = HashSet::new();
        for path in paths {
            let reader = BufReader::new(fs::File::open(path)?);
            let session = read(reader, since, &mut report)?;
            if !session.turns.is_empty()
                && session
                    .session_id
                    .as_ref()
                    .is_none_or(|id| seen.insert(id.clone()))
            {
                report.sessions.push(session);
            }
        }
        Ok(report)
    }
}

fn counters(v: &Value) -> Option<Usage> {
    let number = |key: &str| match &v[key] {
        Value::Null => Some(None),
        n => n.as_u64().map(Some),
    };
    let usage = Usage {
        input_tokens: number("input_tokens")?,
        cached_input_tokens: number("cached_input_tokens")?,
        output_tokens: number("output_tokens")?,
        reasoning_output_tokens: number("reasoning_output_tokens")?,
    };
    (usage != Usage::default()
        && !matches!((usage.input_tokens, usage.cached_input_tokens), (Some(i),Some(c)) if c>i))
    .then_some(usage)
}

// Codex input includes cache hits. Difference raw counters before splitting
// them, and start a new epoch if any cumulative counter falls.
fn increment(total: Usage, previous: Option<Usage>, last: Option<Usage>) -> Option<Usage> {
    let old = previous.unwrap_or_default();
    let last = last.unwrap_or_default();
    let fell = |a: Option<u64>, b: Option<u64>| matches!((a,b),(Some(x),Some(y)) if x<y);
    let reset = previous.is_none()
        || fell(total.input_tokens, old.input_tokens)
        || fell(total.cached_input_tokens, old.cached_input_tokens)
        || fell(total.output_tokens, old.output_tokens)
        || fell(total.reasoning_output_tokens, old.reasoning_output_tokens);
    let delta = |a: Option<u64>, b: Option<u64>, fallback| match (a, b) {
        (Some(n), _) if reset => Some(n),
        (Some(n), Some(p)) => Some(n - p),
        _ => fallback,
    };
    let mut usage = Usage {
        input_tokens: delta(total.input_tokens, old.input_tokens, last.input_tokens),
        cached_input_tokens: delta(
            total.cached_input_tokens,
            old.cached_input_tokens,
            last.cached_input_tokens,
        ),
        output_tokens: delta(total.output_tokens, old.output_tokens, last.output_tokens),
        reasoning_output_tokens: delta(
            total.reasoning_output_tokens,
            old.reasoning_output_tokens,
            last.reasoning_output_tokens,
        ),
    };
    usage.input_tokens = match (usage.input_tokens, usage.cached_input_tokens) {
        (Some(i), Some(c)) => Some(i.checked_sub(c)?),
        _ => None,
    };
    Some(usage)
}

#[derive(Default)]
struct Replay {
    session_id: Option<String>,
    run_id: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    turn_id: Option<String>,
    current: Option<usize>,
    indices: HashMap<String, usize>,
    events: HashSet<String>,
    previous: Option<Usage>,
    turns: Vec<Turn>,
}

impl Replay {
    fn accept(
        &mut self,
        row: Value,
        since: Option<DateTime<Utc>>,
        report: &mut Report,
    ) -> Option<()> {
        let p = &row["payload"];
        match row["type"].as_str()? {
            "session_meta" => {
                self.session_id = Some(label(&p["id"])?);
                self.run_id = label(&p["run_id"]);
            }
            "turn_context" => {
                p.as_object()?;
                self.model = label(&p["model"]);
                self.effort = label(&p["effort"]).or_else(|| label(&p["reasoning_effort"]));
                self.turn_id = label(&p["turn_id"]);
                self.current = self
                    .turn_id
                    .as_ref()
                    .and_then(|id| self.indices.get(id).copied());
            }
            "event_msg" if p["type"].as_str()? == "token_count" => {
                let time = DateTime::parse_from_rfc3339(row["timestamp"].as_str()?)
                    .ok()?
                    .to_utc();
                let info = p.get("info")?;
                if info.is_null() {
                    return Some(());
                } // rate-limit update only
                let parse = |v: &Value| {
                    if v.is_null() {
                        Some(None)
                    } else {
                        counters(v).map(Some)
                    }
                };
                let total = parse(&info["total_token_usage"])?;
                let last = parse(&info["last_token_usage"])?;
                total.or(last)?;
                let usage = increment(total.unwrap_or_default(), self.previous, last)?;
                if let Some(id) = label(&row["id"])
                    .or_else(|| label(&row["event_id"]))
                    .or_else(|| label(&p["event_id"]))
                    .or_else(|| label(&p["id"]))
                    && !self.events.insert(id)
                {
                    return Some(());
                }
                let repeated = total.is_some() && total == self.previous;
                // A last-only record advances the baseline too.
                self.previous = total.or_else(|| {
                    last.map(|value| self.previous.map_or(value, |old| old.combine(value)))
                });
                if repeated || since.is_some_and(|start| time < start) {
                    return Some(());
                }
                if let Some(index) = self.current {
                    let turn = &mut self.turns[index];
                    turn.usage = turn.usage.combine(usage);
                    if turn.model != self.model {
                        turn.model = None;
                    }
                    if turn.effort != self.effort {
                        turn.effort = None;
                    }
                } else {
                    let index = self.turns.len();
                    if let Some(id) = &self.turn_id {
                        self.indices.insert(id.clone(), index);
                    }
                    self.current = Some(index);
                    self.turns.push(Turn {
                        reported: None,
                        turn_id: self.turn_id.clone(),
                        model: self.model.clone(),
                        effort: self.effort.clone(),
                        usage,
                    });
                }
            }
            _ => report.unknown += 1,
        }
        Some(())
    }
}

/// Exec events carry cumulative usage directly. Rollouts can instead carry
/// only increments, so replay them with the same deduplication as scan().
pub(crate) fn log_usage(text: &str) -> (Option<Usage>, Option<&'static str>) {
    let mut replay = Replay::default();
    let mut exit = None;
    let _ = read_lines(text.as_bytes(), &mut Report::default(), |row, report| {
        match row["type"].as_str() {
            Some("turn.completed") => {
                exit = Some("ok");
                replay.previous = counters(&row["usage"]).or(replay.previous);
            }
            Some("turn.failed") => exit = Some("failed"),
            _ if row["payload"]["type"] == "token_count" && row["timestamp"].is_null() => {
                replay.previous =
                    counters(&row["payload"]["info"]["total_token_usage"]).or(replay.previous);
            }
            _ => return replay.accept(row, None, report),
        }
        Some(())
    });
    (replay.previous, exit)
}

fn read(
    reader: impl BufRead,
    since: Option<DateTime<Utc>>,
    report: &mut Report,
) -> io::Result<Session> {
    let mut state = Replay::default();
    read_lines(reader, report, |row, report| {
        state.accept(row, since, report)
    })?;
    Ok(Session {
        summary: None,
        span: None,
        session_id: state.session_id,
        run_id: state.run_id,
        turns: state.turns,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn turn_effort_comes_from_its_own_context() {
        let data = br#"{"type":"turn_context","payload":{"turn_id":"one","effort":"high"}}
{"type":"event_msg","timestamp":"2026-01-01T00:00:00Z","payload":{"type":"token_count","info":{"last_token_usage":{"output_tokens":1}}}}
{"type":"turn_context","payload":{"turn_id":"two","reasoning_effort":"low"}}
{"type":"event_msg","timestamp":"2026-01-01T00:00:01Z","payload":{"type":"token_count","info":{"last_token_usage":{"output_tokens":1}}}}
{"type":"turn_context","payload":{"turn_id":"three"}}
{"type":"event_msg","timestamp":"2026-01-01T00:00:02Z","payload":{"type":"token_count","info":{"last_token_usage":{"output_tokens":1,"reasoning_output_tokens":1}}}}"#;
        let mut report = Report::default();
        let session = read(&data[..], None, &mut report).unwrap();
        assert_eq!(report.malformed, 0);
        let json = session.to_json();
        let turns = json["turns"].as_array().unwrap();
        assert_eq!(turns.len(), 3);
        assert_eq!(turns[0].get("effort"), Some(&json!("high")));
        assert_eq!(turns[1].get("effort"), Some(&json!("low")));
        assert_eq!(turns[2].get("effort"), Some(&Value::Null));
    }

    #[test]
    fn turn_effort_stays_unknown_after_conflicting_contexts() {
        let data = br#"{"type":"turn_context","payload":{"turn_id":"one","model":"model-a","effort":"high"}}
{"type":"event_msg","timestamp":"2026-01-01T00:00:00Z","payload":{"type":"token_count","info":{"last_token_usage":{"output_tokens":1}}}}
{"type":"turn_context","payload":{"turn_id":"two","model":"model-a","effort":"low"}}
{"type":"event_msg","timestamp":"2026-01-01T00:00:01Z","payload":{"type":"token_count","info":{"last_token_usage":{"output_tokens":1}}}}
{"type":"turn_context","payload":{"turn_id":"one","model":"model-a","effort":"medium"}}
{"type":"event_msg","timestamp":"2026-01-01T00:00:02Z","payload":{"type":"token_count","info":{"last_token_usage":{"output_tokens":1}}}}
{"type":"turn_context","payload":{"turn_id":"one","model":"model-a","effort":"high"}}
{"type":"event_msg","timestamp":"2026-01-01T00:00:03Z","payload":{"type":"token_count","info":{"last_token_usage":{"output_tokens":1}}}}"#;
        let mut report = Report::default();
        let session = read(&data[..], None, &mut report).unwrap();
        assert_eq!(report.malformed, 0);
        let json = session.to_json();
        let turns = json["turns"].as_array().unwrap();
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].get("effort"), Some(&Value::Null));
        assert_eq!(turns[0]["model"], "model-a");
        assert_eq!(turns[0]["usage"]["output_tokens"], 3);
        assert_eq!(turns[1].get("effort"), Some(&json!("low")));
    }

    #[test]
    fn last_only_then_cumulative_duplicate_and_reset() {
        let mut replay = Replay::default();
        let mut report = Report::default();
        for (id, key, n) in [
            ("a", "last_token_usage", 5),
            ("b", "total_token_usage", 8),
            ("a", "last_token_usage", 5),
            ("c", "total_token_usage", 2),
        ] {
            let row = json!({"timestamp":"2026-01-01T00:00:00Z","type":"event_msg","id":id,
                "payload":{"type":"token_count","info":{(key):{"output_tokens":n}}}});
            replay.accept(row, None, &mut report).unwrap();
        }
        assert_eq!(replay.turns[0].usage.output_tokens, Some(10));
        assert_eq!(replay.turns[0].usage.input_tokens, None);
    }

    #[test]
    fn invalid_counters_and_oversized_lines_do_not_hide_next_row() {
        let mut data = vec![b'x'; 1024 * 1024 + 20];
        data.extend_from_slice(br#"
{"type":"event_msg","timestamp":"2026-01-01T00:00:00Z","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1,"cached_input_tokens":2}}}}
{"type":"event_msg","timestamp":"2026-01-01T00:00:01Z","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":5,"output_tokens":0}}}}"#);
        let mut report = Report::default();
        let session = read(&data[..], None, &mut report).unwrap();
        assert_eq!(report.malformed, 2);
        assert_eq!(session.totals().input_tokens, None);
        assert_eq!(session.totals().output_tokens, Some(0));
    }

    #[test]
    fn counters_full_object_maps_every_field() {
        let row = json!({
            "input_tokens": 213,
            "cached_input_tokens": 87,
            "output_tokens": 29,
            "reasoning_output_tokens": 11
        });
        let usage = counters(&row).unwrap();
        assert_eq!(usage.input_tokens, Some(213));
        assert_eq!(usage.cached_input_tokens, Some(87));
        assert_eq!(usage.output_tokens, Some(29));
        assert_eq!(usage.reasoning_output_tokens, Some(11));
    }

    #[test]
    fn counters_missing_and_non_integer_fields() {
        // A missing field is absent, not zero.
        let row = json!({"input_tokens": 64, "output_tokens": 7});
        let usage = counters(&row).unwrap();
        assert_eq!(usage.input_tokens, Some(64));
        assert_eq!(usage.cached_input_tokens, None);
        assert_eq!(usage.output_tokens, Some(7));
        assert_eq!(usage.reasoning_output_tokens, None);
        // An explicit null is absent too.
        let row = json!({"input_tokens": null, "output_tokens": 4});
        let usage = counters(&row).unwrap();
        assert_eq!(usage.input_tokens, None);
        assert_eq!(usage.cached_input_tokens, None);
        assert_eq!(usage.output_tokens, Some(4));
        assert_eq!(usage.reasoning_output_tokens, None);
        // An object with no field at all is not a count.
        assert!(counters(&json!({})).is_none());
        // A non-integer field rejects the whole object.
        let row = json!({"input_tokens": 64, "cached_input_tokens": "32"});
        assert!(counters(&row).is_none());
        let row = json!({"output_tokens": 1.5});
        assert!(counters(&row).is_none());
    }

    #[test]
    fn counters_non_object_is_none() {
        assert!(counters(&json!(7)).is_none());
        assert!(counters(&json!("tokens")).is_none());
        assert!(counters(&json!([3, 5])).is_none());
    }

    #[test]
    fn counters_rejects_cached_above_input() {
        let row = json!({"input_tokens": 5, "cached_input_tokens": 9});
        assert!(counters(&row).is_none());
        // Equal counts are kept.
        let row = json!({"input_tokens": 9, "cached_input_tokens": 9, "output_tokens": 2});
        let usage = counters(&row).unwrap();
        assert_eq!(usage.input_tokens, Some(9));
        assert_eq!(usage.cached_input_tokens, Some(9));
        assert_eq!(usage.output_tokens, Some(2));
        assert_eq!(usage.reasoning_output_tokens, None);
    }

    #[test]
    fn increment_first_row_previous_none() {
        // A last-only row counts the whole last usage.
        let last = Usage {
            input_tokens: Some(30),
            cached_input_tokens: Some(12),
            output_tokens: Some(4),
            reasoning_output_tokens: None,
        };
        let usage = increment(Usage::default(), None, Some(last)).unwrap();
        assert_eq!(usage.input_tokens, Some(18));
        assert_eq!(usage.cached_input_tokens, Some(12));
        assert_eq!(usage.output_tokens, Some(4));
        assert_eq!(usage.reasoning_output_tokens, None);
        // A total already present is taken raw, not differenced.
        let total = Usage {
            input_tokens: Some(26),
            cached_input_tokens: Some(6),
            output_tokens: Some(9),
            reasoning_output_tokens: Some(1),
        };
        let usage = increment(total, None, None).unwrap();
        assert_eq!(usage.input_tokens, Some(20));
        assert_eq!(usage.cached_input_tokens, Some(6));
        assert_eq!(usage.output_tokens, Some(9));
        assert_eq!(usage.reasoning_output_tokens, Some(1));
    }

    #[test]
    fn increment_growing_total_differences() {
        let previous = Usage {
            input_tokens: Some(50),
            cached_input_tokens: Some(20),
            output_tokens: Some(9),
            reasoning_output_tokens: Some(6),
        };
        let total = Usage {
            input_tokens: Some(70),
            cached_input_tokens: Some(25),
            output_tokens: Some(15),
            reasoning_output_tokens: Some(6),
        };
        let usage = increment(total, Some(previous), None).unwrap();
        assert_eq!(usage.input_tokens, Some(15));
        assert_eq!(usage.cached_input_tokens, Some(5));
        assert_eq!(usage.output_tokens, Some(6));
        assert_eq!(usage.reasoning_output_tokens, Some(0));
    }

    #[test]
    fn increment_duplicate_total_gives_no_change() {
        let previous = Usage {
            input_tokens: Some(40),
            cached_input_tokens: Some(16),
            output_tokens: Some(11),
            reasoning_output_tokens: None,
        };
        let usage = increment(previous, Some(previous), None).unwrap();
        assert_eq!(usage.input_tokens, Some(0));
        assert_eq!(usage.cached_input_tokens, Some(0));
        assert_eq!(usage.output_tokens, Some(0));
        assert_eq!(usage.reasoning_output_tokens, None);
    }

    #[test]
    fn increment_total_below_previous_resets() {
        let previous = Usage {
            input_tokens: Some(80),
            cached_input_tokens: Some(30),
            output_tokens: Some(20),
            reasoning_output_tokens: Some(9),
        };
        let total = Usage {
            input_tokens: Some(25),
            cached_input_tokens: Some(10),
            output_tokens: Some(6),
            reasoning_output_tokens: Some(4),
        };
        let usage = increment(total, Some(previous), None).unwrap();
        assert_eq!(usage.input_tokens, Some(15));
        assert_eq!(usage.cached_input_tokens, Some(10));
        assert_eq!(usage.output_tokens, Some(6));
        assert_eq!(usage.reasoning_output_tokens, Some(4));
    }
}
