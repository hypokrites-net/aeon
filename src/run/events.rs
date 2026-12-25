// SPDX-License-Identifier: BSD-3-Clause
//! What a collector is shown of a run, and what it may add to the log.
use super::log;

/// A process in the tree at one sample, passed to collectors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservedProc {
    pub pid: u32,
    pub ppid: u32,
    pub command: String,
}

/// The tree at one sample. Collectors must not assume a process is still alive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    pub run_id: String,
    pub processes: Vec<ObservedProc>,
}

/// A JSON value a collector may attach to an extension event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldValue {
    U64(u64),
    Str(String),
}

/// One extra action, such as `file` or `net`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionEvent {
    pub kind: String,
    pub fields: Vec<(String, FieldValue)>,
}

impl ExtensionEvent {
    /// Schema 1 file event.
    pub fn file_event(pid: u32, op: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            kind: "file".into(),
            fields: vec![
                ("pid".into(), FieldValue::U64(u64::from(pid))),
                ("op".into(), FieldValue::Str(op.into())),
                ("path".into(), FieldValue::Str(path.into())),
            ],
        }
    }

    /// Schema 1 network event.
    pub fn net_event(pid: u32, proto: impl Into<String>, remote: impl Into<String>) -> Self {
        Self {
            kind: "net".into(),
            fields: vec![
                ("pid".into(), FieldValue::U64(u64::from(pid))),
                ("proto".into(), FieldValue::Str(proto.into())),
                ("remote".into(), FieldValue::Str(remote.into())),
            ],
        }
    }
}

/// Called on each sample. Return events to append to `actions.jsonl`: deep
/// collection adds `file` and `net`. The default collector adds nothing.
pub trait EventCollector {
    /// The run was paused (true) or resumed (false) by a control signal.
    fn paused(&mut self, _paused: bool) {}

    /// The run goes on after a sleep: its command was started again.
    fn woken(&mut self) {}

    /// Final adapter count, when available after the process exits.
    fn output_tokens(&self) -> Option<u64> {
        None
    }

    fn poll(&mut self, observation: &Observation) -> Vec<ExtensionEvent>;
}

impl EventCollector for () {
    fn poll(&mut self, _: &Observation) -> Vec<ExtensionEvent> {
        Vec::new()
    }
}

pub(super) fn extension_fields(event: &ExtensionEvent) -> Option<String> {
    if !is_name(&event.kind) {
        return None;
    }
    let mut fields = Vec::new();
    for (key, value) in &event.fields {
        if !is_name(key) || key == "schema" || key == "ts" || key == "type" || key == "run_id" {
            continue;
        }
        fields.push(match value {
            FieldValue::U64(v) => log::field_u64(key, *v),
            FieldValue::Str(v) => {
                log::field_str(key, &log::bound_command(&crate::secrets::blank(v)))
            }
        });
    }
    Some(log::join_fields(&fields))
}

fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if text.len() > 32 || !first.is_ascii_lowercase() {
        return false;
    }
    chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_collector_saw_is_blanked_in_its_event() {
        let event = ExtensionEvent {
            kind: "net".into(),
            fields: vec![("to".into(), FieldValue::Str("http://me:pw@host".into()))],
        };
        let fields = extension_fields(&event).unwrap();
        assert_eq!(fields, r#""to":"http://[redacted]@host""#);
    }

    #[test]
    fn extension_names_reject_a_broken_kind() {
        let bad = ExtensionEvent {
            kind: "file\n".into(),
            fields: vec![("path".into(), FieldValue::Str("x".into()))],
        };
        assert!(extension_fields(&bad).is_none());
        let good = ExtensionEvent::net_event(7, "tcp", "host:1");
        let fields = extension_fields(&good).unwrap();
        assert_eq!(fields, r#""pid":7,"proto":"tcp","remote":"host:1""#);
    }
}
