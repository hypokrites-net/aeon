// SPDX-License-Identifier: BSD-3-Clause
//! CloudEvents 1.0 structured JSON, with Aeon's routing extensions.
use serde_json::{Value, json};

/// The routing extension values of one run (`lmtask` ... `lmrun`), and its
/// name (`lmtitle`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Route {
    pub task: String,
    pub project: Option<String>,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub run: Option<String>,
    /// What the run is called.
    pub title: Option<String>,
}

impl Route {
    /// `source`: the run's URI reference, or the task's when there is no run.
    pub fn source(&self) -> String {
        match &self.run {
            Some(run) => format!("/aeon/run/{run}"),
            None => format!("/aeon/task/{}", self.task),
        }
    }
}

/// One CloudEvent. Unknown extensions are never added; empty ones are left off.
pub fn envelope(
    kind: &str,
    route: &Route,
    subject: &str,
    id: &str,
    time: &str,
    data: Value,
) -> Value {
    let mut event = json!({
        "specversion": "1.0",
        "type": kind,
        "source": route.source(),
        "subject": subject,
        "id": id,
        "time": time,
        "datacontenttype": "application/json",
        "data": data,
        "lmtask": route.task,
    });
    for (name, value) in [
        ("lmproject", &route.project),
        ("lmagent", &route.agent),
        ("lmmodel", &route.model),
        ("lmeffort", &route.effort),
        ("lmrun", &route.run),
        ("lmtitle", &route.title),
    ] {
        if let Some(v) = value.as_deref().filter(|v| !v.is_empty()) {
            event[name] = v.into();
        }
    }
    event
}

/// The required context attributes are present and strings.
pub fn valid(event: &Value) -> bool {
    event.get("specversion").and_then(Value::as_str) == Some("1.0")
        && ["id", "source", "type"].iter().all(|k| {
            event
                .get(k)
                .and_then(Value::as_str)
                .is_some_and(|v| !v.is_empty())
        })
}
