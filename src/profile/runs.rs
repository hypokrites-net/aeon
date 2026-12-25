// SPDX-License-Identifier: BSD-3-Clause
//! What the ledger's records say about each run, joined by run id. The
//! profile, the template comparison and the prompt level all start here, so
//! they agree on a run's cost, time, lines and result.
use crate::names::agent_name;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

/// One name for each role, whatever word a record uses; an unknown word stays.
pub(crate) fn role(name: &str) -> &str {
    match name {
        "code" => "coder",
        "test" => "tester",
        "review" | "audit" | "auditor" => "reviewer",
        "docs" | "ui" | "ui-check" => "ui-docs",
        other => other,
    }
}

/// What a record says its run cost. None when it is not known, never $0.
pub(crate) fn usd(e: &Value) -> Option<f64> {
    if e["usd_source"] == "unknown" {
        return None;
    }
    e["usd"].as_f64().or_else(|| e["cost_usd"].as_f64())
}

/// The seconds a record says its run took, under either of its names.
pub(crate) fn seconds(e: &Value) -> Option<f64> {
    seconds_field(e).as_f64()
}

/// The same as the record has it.
pub(crate) fn seconds_field(e: &Value) -> &Value {
    let wall = &e["wall_s"];
    if wall.is_number() {
        wall
    } else {
        &e["duration_s"]
    }
}

/// Every record of the state dir `root`, packed files like live ones.
pub(crate) fn records(root: &Path) -> io::Result<Vec<Value>> {
    let files = crate::ledger::source::records(root)?;
    Ok(files.iter().flat_map(|(_, text)| parse(text)).collect())
}

/// The records of a text, one a line; a line that is none is left out.
pub(crate) fn parse(text: &str) -> impl Iterator<Item = Value> {
    text.lines().filter_map(|l| serde_json::from_str(l).ok())
}

#[derive(Default)]
pub(crate) struct Run {
    /// The start and end records in one: the last value given for a field.
    pub fields: Map<String, Value>,
    pub started: String,
    pub ended: String,
    pub finished: bool,
    pub usd: Option<f64>,
    pub seconds: Option<f64>,
    /// The newest outcome.
    pub result: Option<String>,
    /// Code lines and half the test lines of the outcome, else its landed
    /// lines, else the lines of the end record.
    outcome_lines: Option<f64>,
    end_lines: f64,
}

impl Run {
    pub fn text(&self, key: &str) -> &str {
        self.fields
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
    }
    pub fn field(&self, key: &str) -> &Value {
        self.fields.get(key).unwrap_or(&Value::Null)
    }
    pub fn agent(&self) -> String {
        agent_name(self.text("agent"))
    }
    pub fn lines(&self) -> f64 {
        self.outcome_lines.unwrap_or(self.end_lines)
    }

    fn add(&mut self, e: &Value) {
        let num = |k: &str| e[k].as_f64();
        let ts = || e["ts"].as_str().unwrap_or_default().to_owned();
        match e["event"].as_str() {
            Some(event @ ("start" | "end")) => {
                for (k, v) in e.as_object().into_iter().flatten() {
                    if !v.is_null() && v != "" {
                        self.fields.insert(k.clone(), v.clone());
                    }
                }
                if event == "start" {
                    self.started = ts();
                } else {
                    self.ended = ts();
                    self.finished = true;
                    self.seconds = seconds(e);
                    self.end_lines =
                        num("lines_added").unwrap_or(0.) + num("lines_deleted").unwrap_or(0.);
                }
                self.usd = usd(e).or(self.usd);
            }
            Some("outcome") => {
                if let Some(x) = e["result"].as_str() {
                    self.result = Some(x.to_owned());
                }
                self.usd = usd(e).or(self.usd);
                self.outcome_lines = match (num("code_lines"), num("test_lines")) {
                    (Some(c), Some(t)) if c + t > 0. => {
                        Some(c + crate::ledger::report::TEST_WEIGHT * t)
                    }
                    _ => num("landed_added")
                        .zip(num("landed_removed"))
                        .map(|(a, d)| a + d)
                        .or(self.outcome_lines),
                };
            }
            _ => {}
        }
    }
}

/// The runs of these records by run id.
pub(crate) fn join(events: &[Value]) -> BTreeMap<String, Run> {
    let mut runs = BTreeMap::<String, Run>::new();
    for e in events {
        if let Some(id) = e["run_id"].as_str() {
            runs.entry(id.to_owned()).or_default().add(e);
        }
    }
    runs
}
