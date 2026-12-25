// SPDX-License-Identifier: BSD-3-Clause
//! What a session's current turn did, or its latest one between turns:
//! judged from its actions (a command run, a file changed), never from what
//! was said. Only entry types and tool names are read; text and command
//! lines are skipped by the parser.
use chrono::{DateTime, Utc};
use serde::{
    Deserialize, Deserializer,
    de::{IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use serde_json::Value;
use std::fmt;

/// The time a session spent in turns: from a prompt to the end of its
/// answer, the tool calls between them included. Only the times of a turn's
/// first and last record are read, and of the newest record of all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Clock {
    /// Milliseconds in the turns that ended.
    ms: i64,
    /// A prompt was read and no end of its turn since.
    open: bool,
    /// When its newest turn began, and its newest record's time.
    began: Option<DateTime<Utc>>,
    last: Option<DateTime<Utc>>,
    /// A turn began or ended in a record without a time: the sum is short.
    blind: bool,
}

impl Clock {
    /// A prompt at `at` begins a turn, unless one is open.
    pub fn begin(&mut self, at: Option<DateTime<Utc>>) {
        if !self.open {
            (self.open, self.began) = (true, at);
            self.seen(at);
        }
    }

    /// The newest record was written at `at`.
    pub fn seen(&mut self, at: Option<DateTime<Utc>>) {
        self.blind |= at.is_none();
        self.last = at.or(self.last);
    }

    /// The open turn ended at `at`. It counts as far as it lies after
    /// `since`: a session taken up again by a new process counts from that
    /// one's start. A clock set back gives no time, never less than none.
    pub fn end(&mut self, at: Option<DateTime<Utc>>, since: Option<DateTime<Utc>>) {
        if self.open {
            self.seen(at);
            self.ms += self.span(at, since);
            self.open = false;
        }
    }

    fn span(&self, to: Option<DateTime<Utc>>, since: Option<DateTime<Utc>>) -> i64 {
        let from = self.began.map(|b| since.map_or(b, |s| s.max(b)));
        let span = from
            .zip(to)
            .map(|(from, to)| (to - from).num_milliseconds());
        span.unwrap_or(0).max(0)
    }

    /// Between turns: it rests.
    pub fn rests(&self) -> bool {
        !self.open
    }

    /// Every turn read had its times.
    pub fn told(&self) -> bool {
        !self.blind
    }

    /// Whether `at` lies in its newest turn, as far as that was read.
    pub fn during(&self, at: DateTime<Utc>) -> bool {
        let turn = self.began.zip(self.last);
        turn.is_some_and(|(a, b)| a <= at && at <= b)
    }

    /// The seconds worked by `now`. An open turn goes on to `now` only
    /// while its process `runs`: paused, frozen or gone, it stands at its
    /// newest record.
    pub fn worked(&self, now: DateTime<Utc>, runs: bool, since: Option<DateTime<Utc>>) -> i64 {
        let to = if runs { Some(now) } else { self.last };
        let more = if self.open { self.span(to, since) } else { 0 };
        (self.ms + more) / 1000
    }
}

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
