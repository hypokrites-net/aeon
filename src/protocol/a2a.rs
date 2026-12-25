// SPDX-License-Identifier: BSD-3-Clause
//! A2A 1.0: the dispatch task, its states and its stream events (JSON names
//! of a2a.proto: camelCase fields, `TASK_STATE_*` enum names).
use super::{TASK_METADATA, project};
use serde_json::{Map, Value, json};

/// CloudEvents `type` of each A2A stream event: the proto message name.
pub const STATUS_TYPE: &str = "a2a.v1.TaskStatusUpdateEvent";
pub const ARTIFACT_TYPE: &str = "a2a.v1.TaskArtifactUpdateEvent";

/// A2A's word for a state that is not known: a run closed as lost. Aeon
/// never shows it by itself, so it is no [`TaskState`].
pub const UNSPECIFIED: &str = "TASK_STATE_UNSPECIFIED";

/// The artifacts a run publishes (profile §4).
pub const ARTIFACTS: &[&str] = &["result", "remarks", "change", "logs", "verdict"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskState {
    Submitted,
    Working,
    InputRequired,
    AuthRequired,
    Completed,
    Failed,
    Canceled,
    Rejected,
}

impl TaskState {
    pub const ALL: [TaskState; 8] = [
        TaskState::Submitted,
        TaskState::Working,
        TaskState::InputRequired,
        TaskState::AuthRequired,
        TaskState::Completed,
        TaskState::Failed,
        TaskState::Canceled,
        TaskState::Rejected,
    ];

    pub fn name(self) -> &'static str {
        match self {
            TaskState::Submitted => "TASK_STATE_SUBMITTED",
            TaskState::Working => "TASK_STATE_WORKING",
            TaskState::InputRequired => "TASK_STATE_INPUT_REQUIRED",
            TaskState::AuthRequired => "TASK_STATE_AUTH_REQUIRED",
            TaskState::Completed => "TASK_STATE_COMPLETED",
            TaskState::Failed => "TASK_STATE_FAILED",
            TaskState::Canceled => "TASK_STATE_CANCELED",
            TaskState::Rejected => "TASK_STATE_REJECTED",
        }
    }

    pub fn from_name(name: &str) -> Option<TaskState> {
        Self::ALL.into_iter().find(|s| s.name() == name)
    }

    /// The display form: lower case with hyphens (`input-required`).
    pub fn display(self) -> String {
        self.name()["TASK_STATE_".len()..]
            .to_ascii_lowercase()
            .replace('_', "-")
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            TaskState::Completed | TaskState::Failed | TaskState::Canceled | TaskState::Rejected
        )
    }
}

/// An A2A task as Aeon receives it for dispatch.
#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub id: String,
    pub context_id: Option<String>,
    pub metadata: Map<String, Value>,
}

const LISTS: &[&str] = &[
    "liminal.files",
    "liminal.needs",
    "liminal.after",
    "liminal.command",
];

/// A task id or context id: letters, digits, `.`, `_`, `-`, at most 64.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

impl Task {
    /// A Task object, or `{"task": Task}` (a stream's first response).
    pub fn parse(text: &str) -> Result<Task, String> {
        let value: Value = serde_json::from_str(text).map_err(|e| format!("A2A task: {e}"))?;
        Self::from_value(&value)
    }

    pub fn from_value(value: &Value) -> Result<Task, String> {
        let task = value.get("task").unwrap_or(value);
        let object = task.as_object().ok_or("A2A task: expected an object")?;
        let raw = object
            .get("id")
            .and_then(Value::as_str)
            .ok_or("A2A task: id must be a text")?;
        // TASK::PROJECT shorthand: the project goes to liminal.project.
        let (id, shorthand) = match raw.split_once("::") {
            Some((id, name)) => (id, Some(project::checked(name)?)),
            None => (raw, None),
        };
        if !valid_id(id) {
            return Err(format!(
                "{id:?} is no task ID: 1 to 64 letters, digits and . _ -, as T12 in T12::Website"
            ));
        }
        let id = id.to_owned();
        let context_id = match object.get("contextId") {
            None | Some(Value::Null) => None,
            Some(Value::String(c)) if valid_id(c) => Some(c.clone()),
            Some(_) => return Err("A2A task: contextId must be an ID".into()),
        };
        let mut metadata = match object.get("metadata") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(m)) => m.clone(),
            Some(_) => return Err("A2A task: metadata must be an object".into()),
        };
        let named = match metadata.get(project::KEY) {
            None => None,
            Some(Value::String(p)) => Some(project::checked(p)?),
            Some(_) => return Err("A2A task: liminal.project must be a string".into()),
        };
        if let (Some(a), Some(b)) = (&shorthand, &named)
            && !project::same(a, b)
        {
            return Err(format!(
                "A2A task: {raw} names project {a}, but liminal.project is {b}"
            ));
        }
        if let Some(name) = shorthand.or(named) {
            metadata.insert(project::KEY.into(), name.into());
        }
        for (key, value) in &metadata {
            if !key.starts_with("liminal.") {
                continue;
            }
            if !TASK_METADATA.contains(&key.as_str()) {
                return Err(format!("A2A task: unknown metadata {key}"));
            }
            let list = LISTS.contains(&key.as_str());
            let ok = match value {
                Value::String(_) => key != "liminal.command",
                Value::Array(items) => list && items.iter().all(Value::is_string),
                _ => false,
            };
            if !ok {
                return Err(format!(
                    "A2A task: {key} must be {}",
                    if key == "liminal.command" {
                        "an array of strings"
                    } else if list {
                        "a string or an array of strings"
                    } else {
                        "a string"
                    }
                ));
            }
        }
        Ok(Task {
            id,
            context_id,
            metadata,
        })
    }

    pub fn meta(&self, key: &str) -> Option<&str> {
        self.metadata.get(key).and_then(Value::as_str)
    }

    pub fn meta_list(&self, key: &str) -> Vec<String> {
        match self.metadata.get(key) {
            Some(Value::String(s)) => vec![s.clone()],
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The task as A2A JSON, in a state.
    pub fn to_value(&self, state: TaskState) -> Value {
        let mut task = json!({"id": self.id, "status": {"state": state.name()}});
        if let Some(c) = &self.context_id {
            task["contextId"] = c.clone().into();
        }
        if !self.metadata.is_empty() {
            task["metadata"] = Value::Object(self.metadata.clone());
        }
        task
    }

    fn head(&self) -> Value {
        let mut head = json!({"taskId": self.id});
        if let Some(c) = &self.context_id {
            head["contextId"] = c.clone().into();
        }
        head
    }
}

/// TaskStatusUpdateEvent. `metadata` carries usage while working.
pub fn status_event(
    task: &Task,
    state: TaskState,
    time: &str,
    metadata: Map<String, Value>,
) -> Value {
    let mut event = task.head();
    event["status"] = json!({"state": state.name(), "timestamp": time});
    if !metadata.is_empty() {
        event["metadata"] = Value::Object(metadata);
    }
    event
}

/// An A2A Part. Only one content field is set.
pub fn text_part(text: &str) -> Value {
    json!({"text": text})
}

pub fn data_part(data: Value) -> Value {
    json!({"data": data, "mediaType": "application/json"})
}

pub fn file_part(url: &str, filename: &str, media_type: &str) -> Value {
    json!({"url": url, "filename": filename, "mediaType": media_type})
}

/// TaskArtifactUpdateEvent: one chunk of the artifact named `name`.
/// The artifact id is `<task>-<name>`, so chunks of one artifact join.
pub fn artifact_event(
    task: &Task,
    name: &str,
    parts: Vec<Value>,
    append: bool,
    last_chunk: bool,
) -> Value {
    let mut event = task.head();
    event["artifact"] = json!({
        "artifactId": format!("{}-{name}", task.id),
        "name": name,
        "parts": parts,
    });
    event["append"] = append.into();
    event["lastChunk"] = last_chunk.into();
    event
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_dispatch_task() {
        let task = Task::parse(
            r#"{"id":"T1347q","contextId":"O14","metadata":{"liminal.role":"code","liminal.files":["src/a.rs"],"liminal.agent":"Codex","other":1}}"#,
        )
        .unwrap();
        assert_eq!(task.id, "T1347q");
        assert_eq!(task.context_id.as_deref(), Some("O14"));
        assert_eq!(task.meta("liminal.role"), Some("code"));
        assert_eq!(task.meta_list("liminal.files"), ["src/a.rs"]);
        let wrapped = Task::parse(r#"{"task":{"id":"T1"}}"#).unwrap();
        assert_eq!(wrapped.id, "T1");
    }

    #[test]
    fn refuses_bad_tasks() {
        for text in [
            r#"{"contextId":"O1"}"#,
            r#"{"id":"T 1"}"#,
            r#"{"id":"T1","metadata":{"liminal.rol":"code"}}"#,
            r#"{"id":"T1","metadata":{"liminal.role":["code"]}}"#,
            r#"{"id":"T1","metadata":{"liminal.command":"sh"}}"#,
            r#"[]"#,
        ] {
            assert!(Task::parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn states_round_trip_and_display() {
        for s in TaskState::ALL {
            assert_eq!(TaskState::from_name(s.name()), Some(s));
        }
        assert_eq!(TaskState::InputRequired.display(), "input-required");
        assert!(TaskState::from_name("TASK_STATE_UNSPECIFIED").is_none());
    }
}
