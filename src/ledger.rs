// SPDX-License-Identifier: BSD-3-Clause
//! Replay ledger files in append order. Retain stage payloads so new
//! metrics and explicit nulls survive without conflating verdict and outcome.

use chrono::DateTime;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::{self, BufRead, Read};

pub mod archive;
pub mod audit;
pub mod cost;
pub mod db;
pub(crate) mod newest;
pub mod own;
pub mod quota;
pub mod report;
pub mod source;
pub mod survival;

const MAX_LINE: usize = 1024 * 1024;
type Fields = Map<String, Value>;

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pool {
    pub agent: String,
    pub window: String,
    pub resets_at: Option<String>,
}

#[derive(Default, Debug)]
pub struct Ledger {
    /// Run ID to available stages, including the latest progress and watchdog note.
    pub runs: BTreeMap<String, Fields>,
    /// Runs that do not count ([`crate::strike`]), with their stages and why.
    /// A plain replay leaves every run in `runs`.
    pub struck: BTreeMap<String, Value>,
    /// Oldest observation first, with ledger order breaking ties.
    pub probes: BTreeMap<Pool, Vec<Value>>,
    pub balances: BTreeMap<String, Vec<Value>>,
    /// (agent, window) to refused or unreadable probes: a failed reading,
    /// never a figure. A failure after the last good reading makes it stale.
    pub failed_probes: BTreeMap<(String, String), Vec<Value>>,
    /// Where agents' shares are to be by a date, in the order they were
    /// recorded. [`crate::target`] says which hold.
    pub(crate) targets: Vec<crate::target::Said>,
    pub malformed: usize,
    pub unknown: usize,
}

impl Ledger {
    pub fn to_json(&self) -> Value {
        let mut probes: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
        for (pool, readings) in &self.probes {
            probes.entry(&pool.agent).or_default().push(json!({
                "window": pool.window, "resets_at": pool.resets_at, "readings": readings
            }));
        }
        json!({"runs": self.runs, "probes": probes, "balances": self.balances,
               "malformed": self.malformed, "unknown": self.unknown})
    }
}

pub fn read(reader: impl BufRead) -> io::Result<Ledger> {
    let mut replay = Replay::default();
    replay.append(reader)?;
    Ok(replay.finish())
}

#[derive(Default)]
pub struct Replay {
    ledger: Ledger,
    fixes: BTreeMap<String, Fields>,
}

impl Replay {
    /// Append one snapshot. A complete JSON value at EOF needs no newline.
    pub fn append(&mut self, mut reader: impl BufRead) -> io::Result<()> {
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let n = reader
                .by_ref()
                .take(MAX_LINE as u64 + 1)
                .read_until(b'\n', &mut buf)?;
            if n == 0 {
                return Ok(());
            }
            if n > MAX_LINE {
                if !buf.ends_with(b"\n") {
                    reader.skip_until(b'\n')?;
                }
                self.ledger.malformed += 1;
            } else if serde_json::from_slice::<Fields>(&buf)
                .ok()
                .and_then(|row| self.accept(row))
                .is_none()
            {
                self.ledger.malformed += 1;
            }
        }
    }

    pub(crate) fn accept(&mut self, mut row: Fields) -> Option<()> {
        // Normalize before indexing so mixed ledgers retain one series and one balance.
        if let Some(Value::String(name)) = row.get_mut("agent") {
            *name = crate::names::agent_name(name);
        }
        if row.get("event").is_some_and(|e| e == crate::target::EVENT) {
            self.ledger.targets.push(crate::target::Said::read(&row)?);
            return Some(());
        }
        // Its place in the chain is no part of what a record says.
        crate::chain::strip(&mut row);
        let event = string(&row, "event")?;
        match event {
            crate::chain::EVENT | quota::EVENT | quota::ERROR => {}
            // Read by `crate::identity`, which says whether they count.
            crate::identity::IDENTITY | crate::identity::keyring::EVENT | crate::host::EVENT => {}
            // Read by `crate::tools`.
            crate::tools::EVENT => {}
            // The start of a chat: it says where the session is, not what.
            crate::chat::EVENT => {
                string(&row, "session")?;
            }
            crate::identity::CREATED | crate::identity::DISPUTE => {
                string(&row, "run_id")?;
            }
            "probe" if row.get("failed").is_some_and(Value::is_string) => {
                // A failed reading carries no figure, so it cannot pass as 0% used.
                if row.contains_key("used_pct") {
                    return None;
                }
                let key = (
                    string(&row, "agent")?.into(),
                    string(&row, "window")?.into(),
                );
                self.ledger
                    .failed_probes
                    .entry(key)
                    .or_default()
                    .push(Value::Object(row));
            }
            "probe" => {
                let pool = Pool {
                    agent: string(&row, "agent")?.into(),
                    window: string(&row, "window")?.into(),
                    resets_at: match row.get("resets_at") {
                        None | Some(Value::Null) => None,
                        _ => Some(string(&row, "resets_at")?.into()),
                    },
                };
                row.get("used_pct")?.as_f64()?;
                self.ledger
                    .probes
                    .entry(pool)
                    .or_default()
                    .push(Value::Object(row));
            }
            "balance" => {
                // Older account-wide credits readings have no client attached.
                if !row.contains_key("agent")
                    && row.get("usd_remaining").is_some_and(Value::is_number)
                {
                    row.insert("agent".into(), json!("OpenRouter"));
                }
                let agent = string(&row, "agent")?.to_owned();
                let mut amounts = [
                    "usd_used",
                    "usd_remaining",
                    "usd_limit",
                    "usd_daily",
                    "usd_weekly",
                    "cost_usd",
                ]
                .iter()
                .filter_map(|key| row.get(*key))
                .peekable();
                if amounts.peek().is_none() || amounts.any(|v| !v.is_null() && !v.is_number()) {
                    return None;
                }
                self.ledger
                    .balances
                    .entry(agent)
                    .or_default()
                    .push(Value::Object(row));
            }
            "correct" | "correction" => {
                let key = if row.contains_key("replaces") {
                    "replaces"
                } else {
                    "run_id"
                };
                let id = string(&row, key)?.to_owned();
                // Where the correction was written is not where the run was.
                for key in ["ts", "event", "run_id", "replaces", crate::host::ID] {
                    row.remove(key);
                }
                if row.is_empty() || !row.iter().all(|(k, v)| valid_fix(k, v)) {
                    return None;
                }
                self.fixes.entry(id).or_default().extend(row);
            }
            // Who struck a run and why is read by `crate::strike`.
            crate::strike::STRIKE | crate::strike::UNDO => {
                string(&row, "run_id")?;
                let fault = row.get("fault").and_then(Value::as_str);
                if event == crate::strike::STRIKE {
                    string(&row, "reason")?;
                    if fault.is_some_and(|f| !crate::strike::FAULTS.contains(&f)) {
                        return None;
                    }
                }
            }
            "start" | "end" | "task-start" | "task-end" | "verdict" | "outcome" | "note"
            | "progress" => {
                let id = string(&row, "run_id")?.to_owned();
                match event {
                    "verdict" => {
                        string(&row, "verdict")?;
                    }
                    "outcome" => {
                        string(&row, "result")?;
                    }
                    _ => {}
                }
                let stage = event.trim_start_matches("task-").to_owned();
                self.ledger
                    .runs
                    .entry(id)
                    .or_default()
                    .insert(stage, Value::Object(row));
            }
            _ => self.ledger.unknown += 1,
        }
        Some(())
    }

    pub fn finish(mut self) -> Ledger {
        // Delay fixes until all manifests have supplied their last stages.
        for (id, fix) in self.fixes {
            let Some(run) = self.ledger.runs.get_mut(&id) else {
                continue;
            };
            if let Some(Value::Object(end)) = run.get_mut("end") {
                end.extend(fix);
            } else if let Some(Value::Object(start)) = run.get_mut("start") {
                // A correction that supplies exit closes an interrupted run.
                if fix.contains_key("exit") {
                    let mut end = start.clone();
                    end.extend(fix);
                    end.insert("event".into(), json!("end"));
                    run.insert("end".into(), Value::Object(end));
                } else {
                    start.extend(fix);
                }
            }
        }
        for readings in self.ledger.probes.values_mut() {
            readings.sort_by_cached_key(|r| {
                ["observed_at", "ts"]
                    .iter()
                    .find_map(|key| DateTime::parse_from_rfc3339(r[*key].as_str()?).ok())
            });
        }
        self.ledger
    }
}

fn string<'a>(row: &'a Fields, key: &str) -> Option<&'a str> {
    row.get(key)?.as_str().filter(|s| !s.trim().is_empty())
}

fn valid_fix(key: &str, value: &Value) -> bool {
    match key {
        "tokens" => value.as_object().is_some_and(|tokens| {
            tokens.iter().all(|(k, v)| match k.as_str() {
                "source" => v.is_null() || v.is_string(),
                "in" | "out" | "fresh_in" | "cached_in" => v.is_null() || v.is_number(),
                _ => false,
            })
        }),
        "report_empty" => value.is_null() || value.is_boolean(),
        "exit" | "duration_s" | "files" | "lines_added" | "lines_deleted" | "footer_files"
        | "used_pct_start" | "used_pct_end" | "points" | "findings" | "findings_high"
        | "undo_checked" | "undo_survived" | "landed_added" | "landed_removed" | "landed_net"
        | "landed_files" | "test_lines" | "code_lines" | "wall_s" | "active_s" | "verify_s"
        | "rework_rounds" | "quota_before_pct" | "quota_after_pct" => {
            value.is_null() || value.is_number()
        }
        _ => !key.is_empty() && !value.is_array() && !value.is_object(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn string_returns_present_value() {
        let mut row = Fields::new();
        row.insert("a".into(), Value::String("hello".into()));
        assert_eq!(string(&row, "a"), Some("hello"));
    }

    #[test]
    fn string_rejects_whitespace_only() {
        let mut row = Fields::new();
        row.insert("a".into(), Value::String("   ".into()));
        assert_eq!(string(&row, "a"), None);
    }

    #[test]
    fn string_rejects_missing() {
        let row = Fields::new();
        assert_eq!(string(&row, "a"), None);
    }

    #[test]
    fn string_rejects_non_string() {
        let mut row = Fields::new();
        row.insert("a".into(), json!(1));
        assert_eq!(string(&row, "a"), None);
    }

    #[test]
    fn valid_fix_accepts_tokens_with_allowed_keys() {
        let tokens =
            json!({"source": "s", "in": 1, "out": null, "fresh_in": 2.5, "cached_in": null});
        assert!(valid_fix("tokens", &tokens));
    }

    #[test]
    fn valid_fix_rejects_unknown_token_key() {
        let tokens = json!({"foo": 1});
        assert!(!valid_fix("tokens", &tokens));
    }

    #[test]
    fn valid_fix_rejects_tokens_not_object() {
        assert!(!valid_fix("tokens", &json!("x")));
        assert!(!valid_fix("tokens", &json!(1)));
    }

    #[test]
    fn valid_fix_accepts_report_empty_bool_and_null() {
        assert!(valid_fix("report_empty", &json!(true)));
        assert!(valid_fix("report_empty", &json!(null)));
    }

    #[test]
    fn valid_fix_rejects_report_empty_string() {
        assert!(!valid_fix("report_empty", &json!("x")));
    }

    #[test]
    fn valid_fix_accepts_numeric_key_number_and_null() {
        assert!(valid_fix("exit", &json!(0)));
        assert!(valid_fix("exit", &json!(null)));
    }

    #[test]
    fn valid_fix_rejects_numeric_key_string() {
        assert!(!valid_fix("exit", &json!("x")));
    }

    #[test]
    fn valid_fix_accepts_other_scalar_but_rejects_array_and_object() {
        assert!(valid_fix("foo", &json!(1)));
        assert!(!valid_fix("foo", &json!([])));
        assert!(!valid_fix("foo", &json!({})));
    }

    #[test]
    fn valid_fix_rejects_empty_key() {
        assert!(!valid_fix("", &json!(1)));
    }
}
