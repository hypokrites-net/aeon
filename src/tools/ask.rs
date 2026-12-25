// SPDX-License-Identifier: BSD-3-Clause
//! What a tool says about its sign-in when it is asked with a command of its
//! own that sends no prompt. Aeon opens none of the tool's files for it. The
//! answer has an address, a name or a part of a key in it: it is looked at
//! here, whether somebody is signed in and the ID of the account are taken
//! out, and nothing else leaves this file.

use serde_json::Value;

/// What a tool said.
#[derive(Default, PartialEq)]
pub(super) struct Said {
    /// None: it did not tell.
    pub signed_in: Option<bool>,
    /// The account's ID, in clear: it becomes a mark at once and is written
    /// and shown nowhere.
    pub id: Option<String>,
}

/// A question to one tool.
struct Question {
    tool: &'static str,
    command: &'static [&'static str],
    /// An older version is not asked: one that does not know the command
    /// could take it for a prompt.
    since: [u64; 3],
    read: fn(&str) -> Said,
}

const QUESTIONS: &[Question] = &[
    Question {
        tool: "claude",
        command: &["auth", "status", "--json"],
        since: [2, 1, 100],
        read: claude,
    },
    Question {
        tool: "codex",
        command: &["login", "status"],
        since: [0, 40, 0],
        read: codex,
    },
];

fn claude(answer: &str) -> Said {
    let object = answer.find('{').map(|at| &answer[at..]).unwrap_or_default();
    let mut found = serde_json::Deserializer::from_str(object).into_iter::<Value>();
    let Some(Ok(answer)) = found.next() else {
        return Said::default();
    };
    let signed_in = answer["loggedIn"].as_bool();
    let id = answer["orgId"].as_str().filter(|_| signed_in == Some(true));
    Said {
        signed_in,
        id: id.map(str::to_owned),
    }
}

/// It names no account.
fn codex(answer: &str) -> Said {
    let mut lines = answer.lines().map(str::trim);
    let signed_in = lines.find_map(|line| match line {
        "Not logged in" => Some(false),
        _ => line.starts_with("Logged in using ").then_some(true),
    });
    Said {
        signed_in,
        id: None,
    }
}

fn numbers(version: &str) -> [u64; 3] {
    let mut parts = version.split(|c: char| !c.is_ascii_digit());
    [(); 3].map(|()| parts.next().and_then(|n| n.parse().ok()).unwrap_or(0))
}

/// Ask `tool` of this version with `run`, where there is a way to ask it.
pub(super) fn ask(
    tool: &str,
    version: Option<&str>,
    run: impl FnOnce(&[&str]) -> Option<String>,
) -> Said {
    let new = |q: &&Question| version.is_some_and(|v| numbers(v) >= q.since);
    let question = QUESTIONS.iter().find(|q| q.tool == tool).filter(new);
    let answer = question.and_then(|q| Some((q.read)(&run(q.command)?)));
    answer.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(tool: &str, version: &str, answer: &str) -> (Option<bool>, Option<String>) {
        let said = ask(tool, Some(version), |_| Some(answer.into()));
        (said.signed_in, said.id)
    }

    #[test]
    fn the_answers_say_who_is_signed_in_and_nothing_else_is_taken() {
        let claude = |answer: &str| asked("claude", "2.1.286", answer);
        let full = r#"{
  "loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty",
  "email": "someone@example.com", "orgId": "0b1f", "orgName": "Someone"
}"#;
        assert_eq!(claude(full), (Some(true), Some("0b1f".into())));
        let noise = format!("a note first\n{full}\nand one after");
        assert_eq!(claude(&noise), (Some(true), Some("0b1f".into())));
        assert_eq!(
            claude(r#"{"loggedIn":false,"orgId":"0b1f"}"#),
            (Some(false), None)
        );
        assert_eq!(
            claude(r#"{"loggedIn":true,"orgId":null}"#),
            (Some(true), None)
        );
        assert_eq!(claude("signed in as someone@example.com"), (None, None));
        let codex = |answer: &str| asked("codex", "0.98.0", answer);
        assert_eq!(codex("Logged in using ChatGPT\n"), (Some(true), None));
        assert_eq!(
            codex("\nLogged in using an API key - sk-1***9"),
            (Some(true), None)
        );
        assert_eq!(codex("WARN x\nNot logged in\n"), (Some(false), None));
        assert_eq!(codex("error: no such command"), (None, None));
    }

    /// `claude auth status` would be a prompt to a version without it.
    #[test]
    fn only_a_version_that_knows_the_question_is_asked() {
        let asks = |tool: &str, version: Option<&str>| {
            let mut words = None;
            ask(tool, version, |w| {
                words = Some(w.join(" "));
                None
            });
            words
        };
        let claude = Some("auth status --json".to_owned());
        assert_eq!(asks("claude", Some("2.1.100")), claude);
        assert_eq!(asks("claude", Some("3.0.0")), claude);
        assert_eq!(asks("claude", Some("2.1.99")), None);
        assert_eq!(asks("claude", None), None);
        assert_eq!(
            asks("codex", Some("0.40.0-alpha.1")),
            Some("login status".into())
        );
        assert_eq!(asks("codex", Some("0.1.2505172129")), None);
        assert_eq!(asks("gemini", Some("9.0.0")), None);
    }
}
