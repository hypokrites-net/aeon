// SPDX-License-Identifier: BSD-3-Clause
//! What an agent wrote last and did last, from the end of its own session
//! log. It is read only for the row whose inspector is open, shown there and
//! never stored. Secrets are blanked; a command's text is not taken, only
//! what the agent says the command is for.
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::{
    fs,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

type Time = DateTime<Utc>;

/// The end of a log that is read first, and then where no message is in it.
const TAILS: [u64; 2] = [256 << 10, 4 << 20];
const STEPS: usize = 40;
/// Characters of the message, and of what a step says.
const MESSAGE: usize = 4000;
const STEP: usize = 160;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Words {
    pub last: String,
    /// The newest first.
    pub steps: Vec<(Option<Time>, String)>,
}

/// Text from a log as it may stand on the screen.
fn plain(text: &str, most: usize) -> String {
    let text: String = text.chars().take(4 * most).collect();
    let text = crate::secrets::blank(&text);
    let text = text.replace(char::is_control, " ");
    text.trim().chars().take(most).collect()
}

/// The file's own name: the folders above it are the user's.
fn file(input: &Value) -> Option<&str> {
    let path = input["file_path"].as_str().or(input["path"].as_str())?;
    Some(crate::words::file_name(path)).filter(|n| !n.is_empty())
}

fn claude_step(part: &Value) -> Option<String> {
    let name = part["name"].as_str()?;
    let input = &part["input"];
    let with = |what: &str| match file(input) {
        Some(name) => format!("{what} {name}"),
        None => format!("{what} a file"),
    };
    let said = |what: &str| match input["description"].as_str() {
        Some(why) if !why.trim().is_empty() => format!("{what}: {why}"),
        _ => what.to_owned(),
    };
    Some(match name {
        "Bash" | "PowerShell" => said("Ran a command"),
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => with("Changed"),
        "Read" => with("Read"),
        "Glob" | "Grep" => "Searched the files".into(),
        "WebSearch" | "WebFetch" => "Looked on the web".into(),
        "Agent" | "Task" | "Workflow" => said("Started an agent"),
        other => format!("Used {}", other.rsplit("__").next().unwrap_or(other)),
    })
}

fn codex_step(item: &Value) -> Option<String> {
    Some(match item["type"].as_str()? {
        "FileChange" | "patch_apply_end" => "Changed files".into(),
        "CommandExecution" | "exec_command_end" => {
            let parsed = item["parsed_cmd"].as_array();
            let reads = |k: &Value| {
                matches!(
                    k["type"].as_str(),
                    Some("read" | "search" | "list_files" | "listFiles")
                )
            };
            match parsed {
                Some(all) if !all.is_empty() && all.iter().all(reads) => "Read files".into(),
                _ => "Ran a command".into(),
            }
        }
        "WebSearch" | "web_search_end" => "Looked on the web".into(),
        "McpToolCall" | "mcp_tool_call_end" => "Used a tool".into(),
        _ => return None,
    })
}

impl Words {
    fn line(&mut self, line: &[u8]) {
        let Ok(r) = serde_json::from_slice::<Value>(line) else {
            return;
        };
        let at = r["timestamp"].as_str().and_then(|t| t.parse().ok());
        let (kind, inner) = (r["type"].as_str(), &r["payload"]);
        let step = match kind {
            Some("assistant") => {
                let parts = r["message"]["content"].as_array();
                for part in parts.into_iter().flatten() {
                    match part["type"].as_str() {
                        Some("text") => self.say(part["text"].as_str()),
                        Some("tool_use") => self.step(at, claude_step(part)),
                        _ => {}
                    }
                }
                None
            }
            Some("response_item") if inner["role"] == "assistant" => {
                for part in inner["content"].as_array().into_iter().flatten() {
                    self.say(part["text"].as_str());
                }
                None
            }
            Some("event_msg") if inner["type"] == "item_completed" => codex_step(&inner["item"]),
            Some("event_msg") => codex_step(inner),
            _ => None,
        };
        self.step(at, step);
    }

    fn say(&mut self, text: Option<&str>) {
        if let Some(text) = text.filter(|t| !t.trim().is_empty()) {
            self.last = plain(text, MESSAGE);
        }
    }

    fn step(&mut self, at: Option<Time>, step: Option<String>) {
        if let Some(step) = step {
            self.steps.push((at, plain(&step, STEP)));
        }
    }
}

pub fn read(path: &Path) -> io::Result<Words> {
    let mut file = fs::File::open(path)?;
    let len = file.metadata()?.len();
    let mut words = Words::default();
    for tail in TAILS {
        let from = len.saturating_sub(tail);
        file.seek(SeekFrom::Start(from))?;
        let mut bytes = Vec::new();
        (&mut file).take(tail).read_to_end(&mut bytes)?;
        words = Words::default();
        for line in bytes.split(|&b| b == b'\n').skip(usize::from(from > 0)) {
            words.line(line);
        }
        if from == 0 || !words.last.is_empty() {
            break;
        }
    }
    words.steps.reverse();
    words.steps.truncate(STEPS);
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(name: &str, lines: &[&str]) -> Words {
        let dir = crate::scratch::test_dir("words");
        let path = dir.join(name);
        fs::write(&path, lines.join("\n")).unwrap();
        read(&path).unwrap()
    }

    #[test]
    fn a_claude_log_gives_its_last_message_and_steps_without_commands() {
        let words = of(
            "claude.jsonl",
            &[
                r#"{"type":"user","message":{"content":"my own words"}}"#,
                r#"{"type":"assistant","timestamp":"2026-12-24T05:00:00Z","message":{"content":[{"type":"text","text":"First."},{"type":"tool_use","name":"Bash","input":{"command":"rm -rf private","description":"Tidy up"}}]}}"#,
                r#"{"type":"assistant","timestamp":"2026-12-24T05:01:00Z","message":{"content":[{"type":"tool_use","name":"Edit","input":{"file_path":"C:\\Users\\me\\a\\panels.rs"}},{"type":"text","text":"All\u001b[31m done."}]}}"#,
                r#"{"type":"assistant","timestamp":"2026-"#,
            ],
        );
        assert_eq!(words.last, "All [31m done.");
        let steps: Vec<_> = words.steps.iter().map(|(_, s)| s.as_str()).collect();
        assert_eq!(steps, ["Changed panels.rs", "Ran a command: Tidy up"]);
        assert!(words.steps[0].0 > words.steps[1].0);
        let all = format!("{words:?}");
        for hidden in ["private", "my own words", "Users"] {
            assert!(!all.contains(hidden), "{all}");
        }
    }

    #[test]
    fn a_codex_log_gives_the_same() {
        let words = of(
            "codex.jsonl",
            &[
                r#"{"type":"event_msg","timestamp":"2026-12-24T05:00:00Z","payload":{"type":"item_completed","item":{"type":"CommandExecution","command":"cat x","parsed_cmd":[{"type":"read"}]}}}"#,
                r#"{"type":"event_msg","timestamp":"2026-12-24T05:00:05Z","payload":{"type":"item_completed","item":{"type":"FileChange"}}}"#,
                r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"asked"}]}}"#,
                r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Answered."}]}}"#,
            ],
        );
        assert_eq!(words.last, "Answered.");
        let steps: Vec<_> = words.steps.iter().map(|(_, s)| s.as_str()).collect();
        assert_eq!(steps, ["Changed files", "Read files"]);
    }

    #[test]
    fn a_secret_in_a_message_is_blanked() {
        let key = format!("sk-ant-api03-{}", "a1B2".repeat(22));
        let line = serde_json::json!({"type":"assistant","message":{"content":[
            {"type":"text","text":format!("the key is {key}")}]}});
        let words = of("secret.jsonl", &[&line.to_string()]);
        assert!(words.last.starts_with("the key is") && !words.last.contains(&key));
    }

    #[test]
    fn the_message_is_found_before_a_long_end_without_one() {
        let said =
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Far up."}]}}"#;
        let noise = format!(r#"{{"type":"user","x":"{}"}}"#, "n".repeat(1000));
        let mut lines = vec![said];
        lines.extend(std::iter::repeat_n(noise.as_str(), 400));
        assert_eq!(of("long.jsonl", &lines).last, "Far up.");
    }
}
