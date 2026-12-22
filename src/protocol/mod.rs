// SPDX-License-Identifier: BSD-3-Clause
//! Aeon's orchestration protocol (T1464): A2A tasks and events, CDEvents
//! stages, all in CloudEvents envelopes. docs/PROTOCOL.md is the profile Aeon
//! keeps of its own; nothing here reads planning.
//!
//! - [`a2a`]: the dispatch task (`aeon run --a2a`, MCP `dispatch`), its
//!   states, TaskStatusUpdateEvent and TaskArtifactUpdateEvent.
//! - [`cdevents`]: the delivery stages after `TASK_STATE_COMPLETED`.
//! - [`cloudevent`]: the envelope and its `lm*` extension attributes.
//! - [`bus`]: where events go: Aeon's event log and liminal-net.
//! - [`emit`]: one run's events, in order.
//! - [`recognise`]: what the monitor may show; the rest is stored only.
use serde_json::{Value, json};

pub mod a2a;
pub mod bus;
pub mod cdevents;
pub mod cloudevent;
pub mod dispatch;
pub mod emit;
pub mod recognise;

/// The `liminal.*` fields as one A2A extension (AgentExtension.uri).
pub const EXTENSION_URI: &str = "urn:liminal:a2a:ext:orchestration:0.2";
pub const EXTENSION_VERSION: &str = "0.2";

pub const A2A_VERSION: &str = "1.0.0";
pub const CDEVENTS_VERSION: &str = "0.5.0";
pub const CLOUDEVENTS_VERSION: &str = "1.0.2";

/// The `liminal.*` metadata keys of a dispatch task.
pub const TASK_METADATA: &[&str] = &[
    "liminal.project",
    "liminal.role",
    "liminal.effort",
    "liminal.repo",
    "liminal.files",
    "liminal.needs",
    "liminal.after",
    "liminal.brief",
    "liminal.size",
    "liminal.agent",
    "liminal.model",
    "liminal.run",
    "liminal.command",
];

/// Usage names (OpenTelemetry GenAI) and Aeon's own cost and remarks fields.
pub const USAGE_FIELDS: &[&str] = &[
    "gen_ai.request.model",
    "gen_ai.usage.input_tokens",
    "gen_ai.usage.output_tokens",
    "gen_ai.usage.cache_read.input_tokens",
    "gen_ai.usage.reasoning.output_tokens",
    "liminal.context.used",
    "liminal.cost.usd",
    "liminal.cost.kind",
    "liminal.remarks",
    "liminal.reason",
    "liminal.exit",
];

/// D102 projects; a sub-project may follow after a dot ("AI M&C.Aeon").
pub const PROJECTS: &[&str] = &[
    "Xiu",
    "AI M&C",
    "LIMINAL-NET",
    "Charts",
    "Integrator",
    "Platform",
    "Zeta",
    "Skillz",
    "linux-utilities",
    "planning",
];

/// A D102 project name, or one of its sub-projects.
pub fn valid_project(name: &str) -> bool {
    let (root, sub) = match name.split_once('.') {
        Some((r, s)) => (r, Some(s)),
        None => (name, None),
    };
    PROJECTS.contains(&root)
        && sub.is_none_or(|s| {
            !s.is_empty() && s.len() <= 64 && !s.contains("::") && !s.chars().any(char::is_control)
        })
}

/// `liminal.cost.kind` values.
pub const COST_KINDS: &[&str] = &["exact", "plan-share", "api-estimate"];

/// CloudEvents extension attributes (routing only).
pub const EXTENSIONS: &[&str] = &[
    "lmtask",
    "lmproject",
    "lmagent",
    "lmmodel",
    "lmeffort",
    "lmrun",
    "lmpid",
];

/// `aeon protocols`: the standards, versions and types Aeon understands.
pub fn protocols() -> Value {
    json!({
        "protocols": [
            {
                "standard": "A2A",
                "version": A2A_VERSION,
                "states": a2a::TaskState::ALL.iter().map(|s| s.name()).collect::<Vec<_>>(),
                "types": [a2a::STATUS_TYPE, a2a::ARTIFACT_TYPE],
                "artifacts": a2a::ARTIFACTS,
                "extensions": [{"uri": EXTENSION_URI, "version": EXTENSION_VERSION, "fields": TASK_METADATA}],
            },
            {
                "standard": "CDEvents",
                "version": CDEVENTS_VERSION,
                "types": cdevents::TYPES,
            },
            {
                "standard": "CloudEvents",
                "version": CLOUDEVENTS_VERSION,
                "mode": "structured",
                "extensions": EXTENSIONS,
            },
            {
                "standard": "OpenTelemetry GenAI semantic conventions",
                "version": "development",
                "fields": USAGE_FIELDS,
                "cost_kinds": COST_KINDS,
            },
            {
                "standard": "SMF/1",
                "version": "1",
                "artifact": "result",
            },
        ]
    })
}

/// `aeon card`: Aeon's own A2A Agent Card.
pub fn card() -> Value {
    json!({
        "name": "aeon",
        "description": "Aeon dispatches work (aeon run, MCP dispatch) and publishes its A2A and CDEvents events; aeon top monitors them.",
        "version": env!("AEON_VERSION"),
        "protocolVersion": A2A_VERSION,
        "supportedInterfaces": [{
            "url": "liminal-net://aeon-events",
            "protocolBinding": "JSONRPC",
            "protocolVersion": A2A_VERSION,
        }],
        "capabilities": {
            "streaming": true,
            "pushNotifications": false,
            "extensions": [{
                "uri": EXTENSION_URI,
                "description": "Liminal orchestration fields: liminal.* task metadata, cost and remarks.",
                "required": false,
                "params": {"version": EXTENSION_VERSION},
            }],
        },
        "defaultInputModes": ["application/json"],
        "defaultOutputModes": ["application/json", "text/plain"],
        "skills": [
            {
                "id": "dispatch",
                "name": "Dispatch",
                "description": "Start a worker for an A2A task and publish its states and artifacts.",
                "tags": ["dispatch", "a2a"],
            },
            {
                "id": "event",
                "name": "Delivery event",
                "description": "Publish a CDEvents stage (testcaserun, change) for a task.",
                "tags": ["cdevents"],
            },
        ],
    })
}

#[cfg(test)]
mod tests;
