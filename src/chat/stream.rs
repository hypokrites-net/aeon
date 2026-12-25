// SPDX-License-Identifier: BSD-3-Clause
//! What a tool prints while it answers, read line by line: the session's ID,
//! the pieces of the answer, and how the turn ended. Nothing here keeps a
//! piece longer than it takes to hand it on.
use super::tools::{Prints, Provider};
use serde_json::Value;

/// What one line of a tool's output says.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Said {
    /// The ID of the session this turn belongs to.
    Session(String),
    /// More of the answer.
    Text(String),
    /// Something went wrong that the tool may still get over; it explains an
    /// end without an answer.
    Trouble(String),
    /// The turn failed, in the tool's words.
    Failed(String),
    /// The answer is whole.
    Done,
}

/// The reader of one turn.
pub(super) struct Reader {
    prints: Prints,
    /// The message that is being read came in pieces already.
    pieces: bool,
    /// Something of the answer was handed on.
    any: bool,
}

impl Reader {
    pub fn new(prints: Prints) -> Self {
        Self {
            prints,
            pieces: false,
            any: false,
        }
    }

    /// A line that is no JSON object, or of a type nobody asked for, says
    /// nothing.
    pub fn line(&mut self, line: &str) -> Vec<Said> {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            return Vec::new();
        };
        let said = match self.prints {
            Prints::Claude => self.claude(&v),
            Prints::Codex => self.codex(&v),
        };
        self.any |= said.iter().any(|s| matches!(s, Said::Text(_)));
        said
    }

    fn claude(&mut self, v: &Value) -> Vec<Said> {
        let text = |v: &Value| v.as_str().map(str::to_owned);
        let mut said = Vec::new();
        match v["type"].as_str() {
            Some("system") if v["subtype"] == "init" => {
                said.extend(text(&v["session_id"]).map(Said::Session));
            }
            Some("stream_event") => {
                let event = &v["event"];
                match event["type"].as_str() {
                    Some("message_start") => self.pieces = false,
                    Some("content_block_delta") if event["delta"]["type"] == "text_delta" => {
                        self.pieces = true;
                        said.extend(text(&event["delta"]["text"]).map(Said::Text));
                    }
                    _ => {}
                }
            }
            // The whole message, for a tool that sent no pieces of it. One
            // that stands for an error is told by the result.
            Some("assistant") if !self.pieces && v["error"].is_null() => {
                let blocks = v["message"]["content"].as_array();
                let texts = blocks.into_iter().flatten().filter(|b| b["type"] == "text");
                said.extend(texts.filter_map(|b| text(&b["text"])).map(Said::Text));
            }
            Some("result") => {
                said.extend(text(&v["session_id"]).map(Said::Session));
                let words = text(&v["result"]).filter(|t| !t.trim().is_empty());
                if v["is_error"] == true {
                    let kind = text(&v["subtype"]).unwrap_or_else(|| "error".into());
                    said.push(Said::Failed(words.unwrap_or(kind)));
                } else {
                    said.extend(words.filter(|_| !self.any).map(Said::Text));
                    said.push(Said::Done);
                }
            }
            _ => {}
        }
        said
    }

    fn codex(&mut self, v: &Value) -> Vec<Said> {
        let text = |v: &Value| v.as_str().map(str::to_owned);
        match v["type"].as_str() {
            Some("thread.started") => text(&v["thread_id"]).map(Said::Session),
            Some("item.completed") if v["item"]["type"] == "agent_message" => {
                // Each message is whole: a blank line stands between two.
                let between = if self.any { "\n\n" } else { "" };
                text(&v["item"]["text"]).map(|t| Said::Text(format!("{between}{t}")))
            }
            Some("turn.completed") => Some(Said::Done),
            Some("turn.failed") => {
                let why = text(&v["error"]["message"]);
                Some(Said::Failed(
                    why.unwrap_or_else(|| "the turn failed".into()),
                ))
            }
            // It may try again after one of these.
            Some("error") => text(&v["message"]).map(Said::Trouble),
            _ => None,
        }
        .into_iter()
        .collect()
    }
}

/// Whether a tool's word for a session can stand on a command line: letters,
/// digits, `-`, `_` and `.`, beginning with a letter or digit, so that it is
/// never taken for an option.
pub(super) fn id(text: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    text.len() <= 128
        && text.starts_with(|c: char| c.is_ascii_alphanumeric())
        && text.chars().all(plain)
}

/// Takes the terminal's control characters out of an answer: escape sequences
/// whole, also one that two pieces share, and every other control character
/// but the line feed and the tab.
#[derive(Default)]
pub(super) struct Clean(State);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum State {
    #[default]
    Text,
    /// After ESC.
    Escape,
    /// In a control sequence (`ESC [`), up to its final character.
    Sequence,
    /// In a string (`ESC ]`, `ESC P` and the like), up to BEL or `ESC \`, and
    /// at most to the end of the line.
    Words,
    /// After ESC in such a string.
    WordsEscape,
}

impl Clean {
    pub fn text(&mut self, piece: &str) -> String {
        let mut out = String::with_capacity(piece.len());
        for c in piece.chars() {
            self.0 = match (self.0, c) {
                (State::Text, '\u{1b}') => State::Escape,
                (State::Text, '\u{9b}') => State::Sequence,
                (State::Text, '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}') => State::Words,
                (State::Text, c) => {
                    if c == '\n' || c == '\t' || !c.is_control() {
                        out.push(c);
                    }
                    State::Text
                }
                (State::Escape, '[') => State::Sequence,
                (State::Escape, ']' | 'P' | 'X' | '^' | '_') => State::Words,
                // Characters between ESC and the one that ends it.
                (State::Escape, ' '..='/') => State::Escape,
                (State::Escape, _) => State::Text,
                (State::Sequence, '\u{20}'..='\u{3f}') => State::Sequence,
                (State::Sequence, _) => State::Text,
                // One that never ends takes its line with it and no more.
                (State::Words | State::WordsEscape, '\n') => {
                    out.push(c);
                    State::Text
                }
                (State::Words, '\u{7}' | '\u{9c}') => State::Text,
                (State::Words, '\u{1b}') => State::WordsEscape,
                (State::Words, _) => State::Words,
                (State::WordsEscape, '\u{1b}') => State::WordsEscape,
                (State::WordsEscape, '\\') => State::Text,
                (State::WordsEscape, _) => State::Words,
            };
        }
        out
    }
}

/// A text as one plain line of at most 240 characters.
pub(super) fn one_line(text: &str) -> String {
    let clean = Clean::default().text(text);
    let words: Vec<_> = clean.split_whitespace().collect();
    let line = words.join(" ");
    match line.chars().count() > 240 {
        true => line.chars().take(239).chain(['…']).collect(),
        false => line,
    }
}

/// Why a turn failed, as one plain line: not signed in, limit reached, or
/// what the tool said.
pub(super) fn failure(provider: Provider, said: &str) -> String {
    let (name, program) = (provider.name(), provider.tool().program);
    let said = one_line(said);
    let low = said.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| low.contains(w));
    if has(&[
        "/login",
        "not logged in",
        "not signed in",
        "please log in",
        "please sign in",
        "invalid api key",
        "authentication",
        "unauthorized",
    ]) {
        format!("{name} is not signed in: sign in with `{program}` itself, then ask again ({said})")
    } else if has(&[
        "usage limit",
        "rate limit",
        "limit reached",
        "hit your",
        "quota",
        "limit exceeded",
    ]) {
        format!("{name} has reached its limit ({said})")
    } else {
        format!("{name}: {said}")
    }
}

/// The same for a tool that ended without saying how its turn went.
pub(super) fn ended(provider: Provider, code: Option<i32>, said: &str) -> String {
    let said = one_line(
        said.lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or(""),
    );
    let how = match code {
        Some(code) => format!("its tool ended with code {code} and no answer"),
        None => "its tool was ended before it answered".to_owned(),
    };
    match said.is_empty() {
        true => format!("{}: {how}", provider.name()),
        false => failure(provider, &format!("{how}: {said}")),
    }
}
