// SPDX-License-Identifier: BSD-3-Clause
//! Show only what is recognised (profile §7): a known A2A state, a known
//! CDEvents type, a known usage or extension name. Everything else stays in
//! the event log, unshown, for a later Aeon that knows it.
use super::a2a::{self, TaskState};
use super::cdevents;
use crate::ledger::own;
use serde_json::Value;
use std::collections::BTreeMap;

/// What the monitor shows of one task.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub task: String,
    /// The A2A state while working; the CDEvents stage after completion.
    /// `None` (a blank cell) when the latest stage is not recognised.
    pub stage: Option<String>,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cost_usd: Option<f64>,
    pub cost_kind: Option<String>,
    pub remarks: Option<String>,
    pub artifacts: Vec<String>,
    /// The newest status said `liminal.paused: true`.
    pub paused: bool,
}

impl Row {
    /// `tokens 251004:52873`, a side not yet reported as `-`.
    pub fn tokens(&self) -> String {
        let side = |n: Option<u64>| n.map_or("-".into(), |n| n.to_string());
        format!("tokens {}:{}", side(self.input), side(self.output))
    }

    /// `$0.42` exact, `≈$1.80` plan share, `≈$2.10 api` estimate, `-` unknown.
    pub fn cost(&self) -> String {
        match (self.cost_usd, self.cost_kind.as_deref()) {
            (Some(usd), Some("exact")) => format!("${usd:.2}"),
            (Some(usd), Some("plan-share")) => format!("≈${usd:.2}"),
            (Some(usd), Some("api-estimate")) => format!("≈${usd:.2} api"),
            _ => "-".into(),
        }
    }

    /// The line's protocol cells (elapsed and idle come from the OS).
    pub fn cells(&self) -> String {
        format!(
            "{}  {}  {}  cost {}",
            self.task,
            self.stage.as_deref().unwrap_or(""),
            self.tokens(),
            self.cost()
        )
    }
}

/// The type is one this Aeon understands.
pub fn known_type(kind: &str) -> bool {
    kind == a2a::STATUS_TYPE || kind == a2a::ARTIFACT_TYPE || cdevents::TYPES.contains(&kind)
}

fn usage(row: &mut Row, map: Option<&Value>) {
    let Some(map) = map.and_then(Value::as_object) else {
        return;
    };
    // Only names in the profile; unknown keys are skipped.
    for (key, value) in map {
        match key.as_str() {
            "gen_ai.usage.input_tokens" => row.input = value.as_u64().or(row.input),
            "gen_ai.usage.output_tokens" => row.output = value.as_u64().or(row.output),
            "liminal.cost.usd" => row.cost_usd = value.as_f64().or(row.cost_usd),
            "liminal.cost.kind" => {
                if let Some(k) = value.as_str().filter(|k| super::COST_KINDS.contains(k)) {
                    row.cost_kind = Some(k.into());
                }
            }
            "liminal.remarks" => {
                row.remarks = value.as_str().map(str::to_owned).or(row.remarks.take())
            }
            _ => {}
        }
    }
}

/// Fold events, in log order, into one row per task. Unknown types, states
/// and fields change nothing, except that an unrecognised stage after a
/// known one blanks the stage cell rather than leaving a stale guess.
pub fn rows(events: &[Value]) -> BTreeMap<String, Row> {
    let mut rows: BTreeMap<String, Row> = BTreeMap::new();
    for event in events {
        let Some(task) = event.get("lmtask").and_then(Value::as_str) else {
            continue;
        };
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        let data = event.get("data").unwrap_or(&Value::Null);
        let looks_like_stage = kind.starts_with("dev.cdevents.change.")
            || kind.starts_with("dev.cdevents.testcaserun.");
        if !known_type(kind) && !looks_like_stage {
            continue;
        }
        let row = rows.entry(task.to_owned()).or_insert_with(|| Row {
            task: task.to_owned(),
            ..Row::default()
        });
        match kind {
            a2a::STATUS_TYPE => {
                let state = data["status"]["state"]
                    .as_str()
                    .and_then(TaskState::from_name);
                // After completion the stage comes from CDEvents.
                let staged = row
                    .stage
                    .as_deref()
                    .filter(|s| *s != own::LOST)
                    .is_some_and(|s| TaskState::ALL.iter().all(|t| t.display() != s));
                if !(staged && state == Some(TaskState::Completed)) {
                    row.stage = state.map(TaskState::display);
                }
                // Closed without an end anyone saw.
                if data["metadata"][own::END] == own::LOST {
                    row.stage = Some(own::LOST.into());
                }
                row.paused = state == Some(TaskState::Working)
                    && data["metadata"]["liminal.paused"] == Value::Bool(true);
                usage(row, data.get("metadata"));
            }
            a2a::ARTIFACT_TYPE => {
                if let Some(name) = data["artifact"]["name"].as_str()
                    && a2a::ARTIFACTS.contains(&name)
                    && !row.artifacts.iter().any(|a| a == name)
                {
                    row.artifacts.push(name.into());
                }
            }
            _ => {
                let reason = data["customData"]["liminal.reason"].as_str();
                row.stage = cdevents::stage(kind, reason).map(str::to_owned);
                usage(row, data.get("customData"));
            }
        }
    }
    rows
}
