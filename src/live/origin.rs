// SPDX-License-Identifier: BSD-3-Clause
//! How a job was started, in one word: `app`, `task`, `terminal` or
//! `agent`. Only what the OS shows counts (image path, arguments, the
//! processes above it) and what a session says of itself; the nearest
//! launcher decides, since a dispatcher may itself run inside an app. What
//! cannot be told is left out, never guessed.
use crate::{
    Command, Entry, ProcessSample, Snapshot,
    words::{file_name, program},
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const APP: &str = "app";
pub(super) const TASK: &str = "task";
pub(super) const TERMINAL: &str = "terminal";
pub(super) const AGENT: &str = "agent";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Origin {
    pub word: &'static str,
    /// What says so, for the detail.
    pub evidence: String,
}

impl Origin {
    pub fn new(word: &'static str, evidence: impl Into<String>) -> Self {
        Self {
            word,
            evidence: evidence.into(),
        }
    }
}

/// The origin of every process whose command was read, by pid.
pub(super) fn read(sample: &Snapshot) -> BTreeMap<u32, Origin> {
    sample
        .processes
        .iter()
        .filter_map(|(&pid, p)| Some((pid, origin(sample, pid, p.command.as_ref()?)?)))
        .collect()
}

/// The desktop apps that run a command now: a shell or an interpreter below
/// their own processes.
pub(super) fn commands(sample: &Snapshot) -> BTreeSet<u32> {
    let own = |p: &ProcessSample| {
        let command = p.command.as_ref();
        command.is_some_and(|c| crate::desktop_app(&c.image, &c.argv))
    };
    let runs = |p: &ProcessSample| p.shell.is_some() || p.command.is_some() && !own(p);
    let app = |(&pid, p): (&u32, &ProcessSample)| {
        let mut at = (pid, p);
        let mut found = None;
        for _ in 0..64 {
            let Some(parent) = at.1.parent.filter(|p| *p != at.0) else {
                break;
            };
            let row = sample.processes.get(&parent);
            let Some(row) = row.filter(|p| p.start <= at.1.start) else {
                break;
            };
            at = (parent, row);
            // Its topmost own process is the app.
            if own(row) {
                found = Some(parent);
            }
        }
        found
    };
    let rows = sample.processes.iter().filter(|(_, p)| runs(p));
    rows.filter_map(app).collect()
}

fn origin(sample: &Snapshot, pid: u32, own: &Command) -> Option<Origin> {
    let above = launcher(sample, pid);
    if above.as_ref().is_some_and(|o| o.word == TASK) {
        return above;
    }
    // A turn of a chat answers once and leaves, and is nobody's task: it was
    // started without the tools a task is done with.
    if crate::chat::only_talks(&own.argv) {
        return above;
    }
    if let Some(flag) = headless(own) {
        return Some(Origin::new(TASK, format!("headless: {flag}")));
    }
    // The Claude app keeps a CLI of its own and talks to it in stream-json.
    let path = own.image.replace('\\', "/").to_ascii_lowercase();
    if path.contains("/claude/claude-code/") && own.argv.iter().any(|a| a.contains("stream-json")) {
        return above
            .filter(|o| o.word == APP)
            .or_else(|| Some(Origin::new(APP, "the Claude app's own CLI")));
    }
    above
}

/// The nearest launcher above `pid`.
fn launcher(sample: &Snapshot, pid: u32) -> Option<Origin> {
    let mut at = (pid, sample.processes.get(&pid)?);
    // Nothing unknown between the job and what is looked at.
    let mut direct = true;
    for _ in 0..64 {
        let parent = at.1.parent.filter(|p| *p != at.0)?;
        // A parent that started after its child has the pid of one that left.
        let row = sample
            .processes
            .get(&parent)
            .filter(|p| p.start <= at.1.start)?;
        at = (parent, row);
        if wrapper(row) {
            continue;
        }
        if let Some(c) = &row.command {
            if crate::recognition::is_aeon_run(&c.image, &c.argv) {
                return Some(Origin::new(TASK, format!("aeon run pid {parent}")));
            }
            if crate::desktop_app(&c.image, &c.argv) {
                return direct
                    .then(|| Origin::new(APP, format!("{} pid {parent}", file(&c.image))));
            }
            // Another agent's CLI: what lies above started that one.
            if row.entry.is_some() {
                return None;
            }
        }
        if let Some(c) = row.shell.as_ref().filter(|c| direct && prompt(c)) {
            return Some(Origin::new(
                TERMINAL,
                format!("{} pid {parent}", file(&c.image)),
            ));
        }
        direct = false;
    }
    None
}

fn file(path: &str) -> String {
    super::label(file_name(path), 32)
}

/// Runs the CLI in its place: node for an npm install, uv or pipx for aider.
fn wrapper(row: &ProcessSample) -> bool {
    matches!(row.entry, Some(Entry::Launcher(_)))
        || row
            .command
            .as_ref()
            .is_some_and(|c| matches!(program(&c.image).as_str(), "uv" | "uvx" | "pipx"))
}

/// The argument that makes an agent CLI answer once and leave.
pub(super) fn headless(c: &Command) -> Option<&str> {
    let name = program(&c.image);
    let flags: &[&str] = match name.as_str() {
        "codex" => &["exec"],
        "claude" => &["-p", "--print"],
        "grok" => &["-p", "--prompt", "--prompt-file"],
        "agy" | "gemini" => &["-p", "--prompt", "--print"],
        _ if c.argv.iter().any(|a| program(a) == "aider") || name == "aider" => {
            &["--message", "--message-file"]
        }
        // Node running a CLI's script: the flags follow the script.
        "node" => &["exec", "-p", "--print", "--prompt"],
        _ => &[],
    };
    c.argv
        .iter()
        .take_while(|a| *a != "--")
        .find_map(|a| flags.iter().find(|f| a.split('=').next() == Some(**f)))
        .copied()
}

/// A shell a person types at: no command or script among its arguments.
fn prompt(shell: &Command) -> bool {
    let name = program(&shell.image);
    let args: Vec<_> = shell.argv.iter().map(|a| a.to_ascii_lowercase()).collect();
    match name.as_str() {
        "cmd" => !args.iter().any(|a| a.starts_with("/c")),
        "powershell" | "pwsh" => {
            // `-NoExit` stays at the prompt after its command (editors do so).
            args.iter().any(|a| a == "-noexit")
                || !args.iter().any(|a| {
                    ["-c", "-f", "-e", "-noni"]
                        .iter()
                        .any(|f| a.starts_with(f) && !a.starts_with("-ex"))
                        || !a.starts_with('-') && a.ends_with(".ps1")
                })
        }
        _ => {
            let mut args = args.iter();
            while let Some(a) = args.next() {
                match a.as_str() {
                    "--init-file" | "--rcfile" => {
                        args.next();
                    }
                    // `-lc COMMAND`, or a script's name.
                    a if !a.starts_with('-') => return false,
                    a if !a.starts_with("--") && a.contains('c') => return false,
                    _ => {}
                }
            }
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE_APP: &str = "C:\\Program Files\\WindowsApps\\Claude_1_x64__a\\app\\Claude.exe";
    const CLAUDE_CLI: &str =
        "C:\\Users\\u\\AppData\\Roaming\\Claude\\claude-code\\2.0.0\\claude.exe";

    /// pid, parent, start, image, arguments.
    type Row<'a> = (u32, u32, u64, &'a str, &'a [&'a str]);

    fn sample(rows: &[Row]) -> Snapshot {
        let mut s = Snapshot::default();
        for (pid, parent, start, image, args) in rows {
            let command = Command {
                image: (*image).into(),
                argv: args.iter().map(|a| a.to_string()).collect(),
                ..Default::default()
            };
            let shell = crate::recognition::shell(image);
            s.processes.insert(
                *pid,
                ProcessSample {
                    parent: Some(*parent),
                    start: *start,
                    entry: crate::recognize(image, args),
                    shell: shell.then(|| command.clone()),
                    command: (!shell && crate::candidate(image)).then_some(command),
                    ..Default::default()
                },
            );
        }
        s
    }

    fn said(rows: &[Row], pid: u32) -> Option<(&'static str, String)> {
        read(&sample(rows))
            .remove(&pid)
            .map(|o| (o.word, o.evidence))
    }

    #[test]
    fn a_session_of_the_claude_app_is_app() {
        let stream: &[&str] = &["--output-format", "stream-json", "--model=m"];
        let rows: [Row; 2] = [(1, 0, 1, CLAUDE_APP, &[]), (2, 1, 2, CLAUDE_CLI, stream)];
        assert_eq!(said(&rows, 2), Some((APP, "Claude.exe pid 1".into())));
        // Its parent cannot be read: the CLI's own folder still says so.
        assert_eq!(
            said(&rows[1..], 2),
            Some((APP, "the Claude app's own CLI".into()))
        );
    }

    #[test]
    fn a_dispatched_run_is_task_even_below_an_app() {
        let rows: [Row; 7] = [
            (1, 0, 1, CLAUDE_APP, &[]),
            (2, 1, 2, CLAUDE_CLI, &["--output-format", "stream-json"]),
            (3, 2, 3, "bash.exe", &["dispatch.sh", "T77001"]),
            (
                4,
                3,
                4,
                "aeon.exe",
                &["run", "--agent", "Codex", "--", "codex"],
            ),
            (5, 4, 5, "codex.exe", &["-m", "model-a"]),
            // Headless too: the dispatcher says more than the flag.
            (7, 4, 7, "codex.exe", &["exec", "-m", "model-a"]),
            // Straight from the session's shell, headless.
            (
                6,
                3,
                6,
                "codex.exe",
                &["exec", "-m", "model-a", "T77002 go"],
            ),
        ];
        assert_eq!(said(&rows, 5), Some((TASK, "aeon run pid 4".into())));
        assert_eq!(said(&rows, 7), Some((TASK, "aeon run pid 4".into())));
        assert_eq!(said(&rows, 6), Some((TASK, "headless: exec".into())));
        assert_eq!(said(&rows, 2).unwrap().0, APP);
        let headless: [(&str, &[&str]); 6] = [
            ("claude", &["-p", "hi"]),
            ("claude", &["--print", "hi"]),
            ("grok", &["--prompt-file", "x"]),
            ("agy", &["-p", "hi"]),
            ("gemini", &["--prompt=hi"]),
            ("python3", &["-m", "aider", "--message", "hi"]),
        ];
        for (image, args) in headless {
            assert_eq!(
                said(&[(9, 0, 1, image, args)], 9).unwrap().0,
                TASK,
                "{image}"
            );
        }
    }

    /// It answers once and leaves, as a dispatched run does, and is none: it
    /// was started without tools. So is every turn, the first and a later.
    #[test]
    fn a_chat_of_aeon_is_no_task() {
        let claude = crate::chat::Provider::Claude.tool();
        let first = claude.args(None, Some("model-a"), None, Some("Aeon @ 1a2b3c4d"));
        let later = claude.args(Some("0b6a3c1e-5d2f"), None, Some("high"), None);
        for turn in [&first, &later] {
            let chat: Vec<&str> = turn.iter().map(String::as_str).collect();
            // A command line that was read without its empty word says the same.
            let read: Vec<&str> = chat.iter().copied().filter(|w| !w.is_empty()).collect();
            assert!(chat.contains(&"--print") && read.len() < chat.len());
            for chat in [&chat[..], &read[..]] {
                let rows: [Row; 2] = [
                    (1, 0, 1, "aeon.exe", &["chat", "Claude"]),
                    (2, 1, 2, "claude.exe", chat),
                ];
                assert_eq!(said(&rows, 2), None, "{chat:?}");
                // Dispatched by Aeon, it is the task of that run.
                let run: &[&str] = &["run", "--agent", "Claude", "--", "claude"];
                let rows: [Row; 2] = [(1, 0, 1, "aeon.exe", run), (2, 1, 2, "claude.exe", chat)];
                assert_eq!(said(&rows, 2), Some((TASK, "aeon run pid 1".into())));
            }
        }
        // With a tool left, or under a name alone, it is a headless run as before.
        let others: [&[&str]; 3] = [
            &["--print", "--name", "Aeon @ 1a2b3c4d"],
            &["--print", "--tools", "", "--strict-mcp-config"],
            &["--print"],
        ];
        for other in others {
            assert_eq!(said(&[(2, 0, 2, "claude.exe", other)], 2).unwrap().0, TASK);
        }
    }

    #[test]
    fn a_cli_at_a_prompt_is_terminal() {
        let shells: [(&str, &[&str]); 6] = [
            ("powershell.exe", &[]),
            ("pwsh.exe", &["-NoLogo", "-ExecutionPolicy", "Bypass"]),
            ("pwsh.exe", &["-noexit", "-command", "init"]),
            ("cmd.exe", &[]),
            ("/usr/bin/zsh", &["-l"]),
            ("/bin/bash", &["--init-file", "x.sh", "-i"]),
        ];
        for (shell, args) in shells {
            let rows: [Row; 3] = [
                (1, 0, 1, shell, args),
                (2, 1, 2, "node", &["/x/@openai/codex/bin/codex.js"]),
                (3, 2, 3, "/x/codex", &["-m", "model-a"]),
            ];
            let got = said(&rows, 3).unwrap_or_else(|| panic!("{shell} {args:?}"));
            assert_eq!(got, (TERMINAL, format!("{} pid 1", file(shell))));
        }
    }

    #[test]
    fn what_cannot_be_told_gets_no_word() {
        let codex: &[&str] = &["T77001 in the prompt"];
        // No parent, a script's shell, an unknown program, another agent.
        assert_eq!(said(&[(3, 1, 3, "codex.exe", codex)], 3), None);
        let parents: [(&str, &[&str]); 6] = [
            ("bash.exe", &["-lc", "codex"]),
            ("bash.exe", &["run.sh"]),
            ("cmd.exe", &["/c", "codex"]),
            ("powershell.exe", &["-File", "run.ps1"]),
            ("editor.exe", &[]),
            ("claude.exe", &[]),
        ];
        for (parent, args) in parents {
            let rows: [Row; 3] = [
                (1, 0, 1, "cmd.exe", &[]),
                (2, 1, 2, parent, args),
                (3, 2, 3, "codex.exe", codex),
            ];
            assert_eq!(said(&rows, 3), None, "{parent} {args:?}");
        }
        // An app or a dispatcher further up started what stands between.
        let run: &[&str] = &["run", "--agent", "Claude", "--", "claude"];
        for (top, args, between) in [
            (CLAUDE_APP, &[][..], "editor.exe"),
            ("aeon.exe", run, "claude.exe"),
        ] {
            let rows: [Row; 3] = [
                (1, 0, 1, top, args),
                (2, 1, 2, between, &[]),
                (3, 2, 3, "codex.exe", codex),
            ];
            assert_eq!(said(&rows, 3), None, "{top}");
        }
        // The parent's pid was taken by a shell that started later.
        let rows: [Row; 2] = [(1, 0, 9, "cmd.exe", &[]), (3, 1, 3, "codex.exe", codex)];
        assert_eq!(said(&rows, 3), None);
    }
}
