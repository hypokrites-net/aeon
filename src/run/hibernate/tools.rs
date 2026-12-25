// SPDX-License-Identifier: BSD-3-Clause
//! Which tools can go on with an earlier session, and how: one row each. A
//! command line is only understood when every option in it is in its row, so
//! that a prompt is never taken for the value of an option, nor the other way
//! round. What is not understood is not stopped.
use std::path::Path;

/// How the session is named when the tool is started again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wake {
    /// An option with the session as its value.
    Option(&'static str),
    /// Words after the command word, then the session.
    Words(&'static [&'static str]),
}

/// Where a tool keeps its sessions, below its home.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Store {
    /// `DIR/<any folder>/<session>.jsonl`.
    Each(&'static str),
    /// Any file below `DIR` whose name ends with `<session>.jsonl`.
    Below(&'static str),
}

/// One tool.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Tool {
    pub name: &'static str,
    /// The program, without folder and ending.
    pub programs: &'static [&'static str],
    /// The command word of a run without a screen; none where an option says it.
    pub command: &'static [&'static str],
    /// The options of which one says that it runs without a screen.
    pub headless: &'static [&'static str],
    /// Options without a value, with one, and with any number of them.
    pub plain: &'static [&'static str],
    pub valued: &'static [&'static str],
    pub many: &'static [&'static str],
    /// The options whose value is the session.
    pub session: &'static [&'static str],
    /// Options that choose a session without naming it.
    pub latest: &'static [&'static str],
    /// With one of these it keeps no session, or takes its prompts from the
    /// one who started it: `--option` or `--option=value`.
    pub never: &'static [&'static str],
    /// A word in place of the prompt that says it comes by standard input.
    pub stdin: Option<&'static str>,
    /// The keys of a JSON line of its output that hold the session, and how a
    /// plain line that tells it begins.
    pub keys: &'static [&'static str],
    pub lines: &'static [&'static str],
    pub wake: Wake,
    pub store: Option<Store>,
    /// What it prints, in small letters, when it does not know the session.
    pub gone: &'static [&'static str],
    /// The version a sleep and a wake were tried with.
    pub tried: &'static str,
}

/// Not tried with the program: written from its documented command forms.
const UNTRIED: &str = "not tried";

pub(crate) const TOOLS: &[Tool] = &[
    Tool {
        name: "Claude Code",
        programs: &["claude"],
        command: &[],
        headless: &["-p", "--print"],
        plain: &[
            "-p",
            "--print",
            "--verbose",
            "--dangerously-skip-permissions",
            "--allow-dangerously-skip-permissions",
            "--fork-session",
            "--ide",
            "--strict-mcp-config",
            "--include-partial-messages",
            "--replay-user-messages",
            "--no-session-persistence",
            "--disable-slash-commands",
            "-c",
            "--continue",
        ],
        valued: &[
            "--model",
            "--effort",
            "--output-format",
            "--input-format",
            "--permission-mode",
            "--permission-prompt-tool",
            "--settings",
            "--setting-sources",
            "--system-prompt",
            "--system-prompt-file",
            "--append-system-prompt",
            "--append-system-prompt-file",
            "--fallback-model",
            "--max-turns",
            "--max-budget-usd",
            "--json-schema",
            "--agent",
            "--agents",
            "--plugin-dir",
            "--debug-file",
            "--session-id",
            "--resume",
            "-r",
        ],
        many: &[
            "--allowedTools",
            "--allowed-tools",
            "--disallowedTools",
            "--disallowed-tools",
            "--tools",
            "--add-dir",
            "--mcp-config",
            "--betas",
        ],
        session: &["--session-id", "--resume", "-r"],
        latest: &["-c", "--continue"],
        never: &["--no-session-persistence", "--input-format=stream-json"],
        stdin: None,
        keys: &["session_id"],
        lines: &[],
        wake: Wake::Option("--resume"),
        store: Some(Store::Each("projects")),
        gone: &["no conversation found"],
        tried: UNTRIED,
    },
    Tool {
        name: "Codex",
        programs: &["codex"],
        command: &["exec", "e"],
        headless: &[],
        plain: &[
            "--json",
            "--full-auto",
            "--dangerously-bypass-approvals-and-sandbox",
            "--yolo",
            "--skip-git-repo-check",
            "--oss",
            "--search",
            "--ephemeral",
            "--last",
        ],
        valued: &[
            "-m",
            "--model",
            "-c",
            "--config",
            "-p",
            "--profile",
            "-s",
            "--sandbox",
            "-a",
            "--ask-for-approval",
            "-C",
            "--cd",
            "-o",
            "--output-last-message",
            "--output-schema",
            "--color",
            "--enable",
            "--disable",
            "--add-dir",
            "--local-provider",
        ],
        many: &["-i", "--image"],
        session: &[],
        latest: &["--last"],
        never: &["--ephemeral"],
        stdin: Some("-"),
        keys: &["thread_id", "session_id"],
        lines: &["session id:"],
        wake: Wake::Words(&["resume"]),
        store: Some(Store::Below("sessions")),
        gone: &["no rollout found", "no saved session"],
        tried: UNTRIED,
    },
];

/// What any tool may print when it does not know a session.
const GONE: &[&str] = &[
    "session not found",
    "no session found",
    "unknown session",
    "conversation not found",
    "thread not found",
];

/// The tool this program is, by its name alone.
pub(crate) fn of(program: &str, tools: &'static [Tool]) -> Option<&'static Tool> {
    let name = program.replace('\\', "/");
    let name = name.rsplit('/').next().unwrap_or_default().to_lowercase();
    let stem = ["exe", "cmd", "bat"]
        .iter()
        .find_map(|end| name.strip_suffix(&format!(".{end}")))
        .unwrap_or(&name);
    tools.iter().find(|t| t.programs.contains(&stem))
}

/// A command line of a tool, taken apart by its row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Line {
    /// The options before the command word and after it, as they were, without
    /// those that choose the session.
    before: Vec<String>,
    after: Vec<String>,
    command: Option<String>,
    /// The option that says it runs without a screen.
    headless: Option<String>,
    pub session: Option<String>,
    /// A session was chosen without its number.
    latest: bool,
    pub prompt: Option<String>,
}

impl Tool {
    fn takes(&self, option: &str) -> Option<Takes> {
        let has = |list: &[&str]| list.contains(&option);
        match () {
            () if has(self.many) => Some(Takes::Many),
            () if has(self.valued) => Some(Takes::One),
            () if has(self.plain) => Some(Takes::None),
            () => None,
        }
    }

    /// Take a command line apart; why not, in words that end a sentence
    /// beginning with the task.
    pub fn read(&self, args: &[String]) -> Result<Line, String> {
        let mut line = Line::default();
        let mut words = Vec::new();
        let mut rest = args.iter().peekable();
        let mut open = true;
        while let Some(arg) = rest.next() {
            if !open || !arg.starts_with('-') || Some(arg.as_str()) == self.stdin {
                words.push(arg.clone());
                continue;
            }
            if arg == "--" {
                open = false;
                continue;
            }
            let (option, joined) = match arg.split_once('=') {
                Some((option, value)) if arg.starts_with("--") => (option, Some(value)),
                _ => (arg.as_str(), None),
            };
            let unknown = || {
                format!(
                    "has the option {option}, which Aeon's table for {} does not know",
                    self.name
                )
            };
            let takes = self.takes(option).ok_or_else(unknown)?;
            let mut values: Vec<String> = joined.iter().map(|v| v.to_string()).collect();
            let plain =
                |next: &&String| !next.starts_with('-') || Some(next.as_str()) == self.stdin;
            match (takes, joined) {
                (Takes::None, Some(_)) => return Err(unknown()),
                (Takes::One, None) => {
                    let value = rest
                        .next()
                        .ok_or_else(|| format!("{option} has no value"))?;
                    values.push(value.clone());
                }
                (Takes::Many, None) => {
                    while let Some(value) = rest.next_if(plain) {
                        values.push(value.clone());
                    }
                }
                _ => {}
            }
            for value in &values {
                let never = format!("{option}={value}");
                if self.never.contains(&never.as_str()) {
                    return Err(format!("runs with {option} {value}, so it cannot go on"));
                }
            }
            if self.never.contains(&option) {
                return Err(format!("runs with {option}, so it keeps no session"));
            }
            if self.session.contains(&option) {
                line.session = values.pop();
                continue;
            }
            if self.latest.contains(&option) {
                line.latest = true;
                continue;
            }
            if self.headless.contains(&option) {
                line.headless.get_or_insert_with(|| option.to_owned());
                continue;
            }
            // Before the command word is before the first word that is none of
            // an option.
            let kept = if words.is_empty() && !self.command.is_empty() {
                &mut line.before
            } else {
                &mut line.after
            };
            kept.push(arg.clone());
            if joined.is_none() {
                kept.extend(values);
            }
        }
        self.words(line, words)
    }

    /// What the words that belong to no option are.
    fn words(&self, mut line: Line, words: Vec<String>) -> Result<Line, String> {
        let mut words = words.into_iter().peekable();
        if !self.command.is_empty() {
            let command = words.next().filter(|w| self.command.contains(&w.as_str()));
            line.command = Some(command.ok_or_else(|| {
                format!(
                    "is no `{} {}`, which is how it runs without a screen",
                    self.programs[0], self.command[0]
                )
            })?);
        } else if line.headless.is_none() && !self.headless.is_empty() {
            return Err(format!(
                "runs with a screen of its own (no {})",
                self.headless[0]
            ));
        }
        if let Wake::Words(again) = self.wake
            && words.peek().is_some_and(|w| again.contains(&w.as_str()))
        {
            words.next();
            if !line.latest {
                line.session = words.next();
            }
        }
        line.prompt = words.next().filter(|w| Some(w.as_str()) != self.stdin);
        match words.next() {
            Some(more) => Err(format!("has more than a prompt ({more})")),
            None => Ok(line),
        }
    }

    /// The session a line of the tool's output tells, if it tells one.
    fn told(&self, text: &str) -> Option<String> {
        let text = text.trim();
        if text.starts_with('{') {
            let row: serde_json::Value = serde_json::from_str(text).ok()?;
            return self
                .keys
                .iter()
                .find_map(|key| session(row[*key].as_str()?));
        }
        let lower = text.to_ascii_lowercase();
        let found = self.lines.iter().find(|begin| lower.starts_with(**begin))?;
        session(text[found.len()..].split_whitespace().next()?)
    }

    /// The session of a run: the last one its output told, as a tool may
    /// begin a new one from the one it was given; else what its command line
    /// names.
    pub fn session(&self, line: &Line, output: &str) -> Option<String> {
        let told = output.lines().rev().find_map(|l| self.told(l));
        told.or_else(|| line.session.as_deref().and_then(session))
    }

    /// The arguments that start it again on `session` with `word` as all it
    /// is told.
    pub fn again(&self, line: &Line, session: &str, word: &str) -> Result<Vec<String>, String> {
        let ends_open = |kept: &[String]| {
            let last = kept.iter().rposition(|w| self.takes(w).is_some());
            last.is_some_and(|at| self.takes(&kept[at]) == Some(Takes::Many))
        };
        let open = "ends with an option that takes any number of values";
        let mut args = line.before.clone();
        args.extend(line.command.clone());
        args.extend(line.after.iter().cloned());
        match self.wake {
            Wake::Option(option) => {
                args.extend([option.to_owned(), session.to_owned()]);
                // An option without a value ends the values of one with many.
                match &line.headless {
                    Some(flag) => args.push(flag.clone()),
                    None if ends_open(&line.after) => return Err(open.into()),
                    None => {}
                }
            }
            Wake::Words(words) => {
                if ends_open(&line.after) {
                    return Err(open.into());
                }
                args.extend(words.iter().map(|w| w.to_string()));
                args.push(session.to_owned());
            }
        }
        args.push(word.to_owned());
        Ok(args)
    }

    /// Whether the tool still has the session: None where Aeon cannot tell.
    pub fn knows(&self, home: Option<&Path>, session: &str) -> Option<bool> {
        let home = home?;
        let name = format!("{session}.jsonl");
        let (dir, depth) = match self.store? {
            Store::Each(dir) => (home.join(dir), 1),
            Store::Below(dir) => (home.join(dir), 4),
        };
        let exact = matches!(self.store, Some(Store::Each(_)));
        // Without its folder nothing is known, not that the session is gone.
        if !dir.is_dir() {
            return None;
        }
        let mut open = vec![(dir, 0)];
        while let Some((dir, level)) = open.pop() {
            for entry in std::fs::read_dir(&dir).ok()?.flatten() {
                let file = entry.file_name().to_string_lossy().into_owned();
                let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
                if is_dir && level < depth {
                    open.push((entry.path(), level + 1));
                } else if !is_dir
                    && (file == name || !exact && file.ends_with(&format!("-{name}")))
                    && (!exact || level == depth)
                {
                    return Some(true);
                }
            }
        }
        Some(false)
    }

    /// Whether what it printed says that it does not know the session.
    pub fn says_gone(&self, output: &str) -> bool {
        let lower = output.to_ascii_lowercase();
        self.gone
            .iter()
            .chain(GONE)
            .any(|said| lower.contains(said))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Takes {
    None,
    One,
    Many,
}

/// A session's number: one word of letters, digits, `-`, `_` and `.`, as no
/// option is.
fn session(word: &str) -> Option<String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    let fits = (4..=128).contains(&word.len()) && !word.starts_with('-');
    (fits && word.chars().all(plain)).then(|| word.to_owned())
}

/// The rows as `aeon hibernate --tools` and the manual print them: the tool,
/// how it must run, how it is started again, and the version a sleep and a
/// wake were tried with.
pub(crate) fn table(tools: &[Tool]) -> Vec<String> {
    let mut rows = vec!["Tool | Runs as | Goes on with | Tried on".to_owned()];
    for tool in tools {
        let program = tool.programs[0];
        let runs = match (tool.command.first(), tool.headless.first()) {
            (Some(word), _) => format!("{program} {word}"),
            (None, Some(option)) => format!("{program} {option}"),
            (None, None) => program.to_owned(),
        };
        let again = match tool.wake {
            Wake::Option(option) => format!("{option} SESSION"),
            Wake::Words(words) => format!("{} SESSION", words.join(" ")),
        };
        rows.push(format!("{} | {runs} | {again} | {}", tool.name, tool.tried));
    }
    rows
}
