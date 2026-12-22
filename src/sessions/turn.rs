// SPDX-License-Identifier: BSD-3-Clause
//! What a session's current turn did, or its latest one between turns:
//! judged from its actions (a command run, a file changed), never from what
//! was said. Only entry types and tool names are read; text and command
//! lines are skipped by the parser.
use serde::{
    Deserialize, Deserializer,
    de::{IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use serde_json::Value;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    /// Answered, searched the web or only read files.
    Chat,
    /// Ran a command or changed a file; what it did.
    Work(&'static str),
}

/// A Claude tool that acts. An unknown name (an MCP tool) tells nothing.
pub(super) fn claude_tool(name: &str) -> Option<Turn> {
    Some(Turn::Work(match name {
        "Bash" | "PowerShell" => "ran a command",
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => "changed a file",
        "Agent" | "Task" | "Workflow" => "started a background agent",
        _ => return None,
    }))
}

/// A completed Codex item. Codex reads files through commands and says so
/// in the types of the parsed command.
pub(super) fn codex_item(kind: &str, parsed: &Kinds) -> Option<Turn> {
    match kind {
        "FileChange" | "patch_apply_end" => Some(Turn::Work("changed a file")),
        "CommandExecution" | "exec_command_end" => {
            let reads = |k: &Kind| {
                matches!(
                    k.kind.as_str(),
                    Some("read" | "search" | "list_files" | "listFiles")
                )
            };
            (parsed.0.is_empty() || !parsed.0.iter().all(reads))
                .then_some(Turn::Work("ran a command"))
        }
        _ => None,
    }
}

/// The type and name of one entry of a list.
#[derive(Deserialize, Default)]
#[serde(default)]
pub(super) struct Kind {
    #[serde(rename = "type")]
    pub kind: Value,
    pub name: Value,
}

/// The types and names in a list; anything that is no list counts as empty.
#[derive(Default)]
pub(super) struct Kinds(pub Vec<Kind>);

impl<'de> Deserialize<'de> for Kinds {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Kinds;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a list")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Kinds, A::Error> {
                let mut out = Vec::new();
                while let Some(k) = a.next_element()? {
                    out.push(k);
                }
                Ok(Kinds(out))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Kinds, A::Error> {
                while a.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(Kinds::default())
            }
            fn visit_str<E>(self, _: &str) -> Result<Kinds, E> {
                Ok(Kinds::default())
            }
            fn visit_unit<E>(self) -> Result<Kinds, E> {
                Ok(Kinds::default())
            }
            fn visit_bool<E>(self, _: bool) -> Result<Kinds, E> {
                Ok(Kinds::default())
            }
            fn visit_u64<E>(self, _: u64) -> Result<Kinds, E> {
                Ok(Kinds::default())
            }
            fn visit_i64<E>(self, _: i64) -> Result<Kinds, E> {
                Ok(Kinds::default())
            }
            fn visit_f64<E>(self, _: f64) -> Result<Kinds, E> {
                Ok(Kinds::default())
            }
        }
        d.deserialize_any(V)
    }
}
