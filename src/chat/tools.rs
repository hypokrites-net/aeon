// SPDX-License-Identifier: BSD-3-Clause
//! The command-line tools a chat goes through: one row each, written after
//! the tool's own `--help`. A row says how one turn is started, how a session
//! is continued by its ID, how the model and the effort are chosen, where the
//! name of the session goes, and what keeps the tool to talking. No row holds
//! a word of a conversation: the text always comes on standard input.

/// Whose chat it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Provider {
    Claude,
    Codex,
    GeminiAg,
    Grok,
    OpenRouter,
}

impl Provider {
    pub const ALL: [Self; 5] = [
        Self::Claude,
        Self::Codex,
        Self::GeminiAg,
        Self::Grok,
        Self::OpenRouter,
    ];

    /// Its name, as the agent registry has it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::GeminiAg => "Gemini-AG",
            Self::Grok => "Grok",
            Self::OpenRouter => "OpenRouter",
        }
    }

    /// The provider of this name, in any case.
    pub fn named(word: &str) -> Option<Self> {
        let is = |p: &Self| p.name().eq_ignore_ascii_case(word);
        Self::ALL.into_iter().find(is)
    }

    /// The name of its folder and of its lock in the state dir.
    pub(super) fn folder(self) -> String {
        self.name().to_ascii_lowercase()
    }

    /// The row of its tool.
    pub fn tool(self) -> &'static Tool {
        let found = TOOLS.iter().find(|tool| tool.provider == self);
        found.expect("every provider has a row")
    }
}

/// Where the name of a session goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Label {
    /// The tool's own option for it.
    Option(&'static str),
    /// The tool has none: the first message begins with a line of it, as the
    /// provider's app takes its title from there.
    FirstLine,
}

/// The form of what a tool prints while it answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prints {
    /// `claude --output-format stream-json`.
    Claude,
    /// `codex exec --json`.
    Codex,
}

/// One tool. In `start` and `resume`, `{options}` is where the other options
/// go and `{id}` is the session; in `model` and `effort`, `{}` is the choice.
#[derive(Debug)]
pub struct Tool {
    pub provider: Provider,
    /// The program, as it is found on PATH.
    pub program: &'static str,
    /// One turn of a new session, with streamed output.
    pub start: &'static [&'static str],
    /// One turn of the session with this ID.
    pub resume: &'static [&'static str],
    pub model: &'static [&'static str],
    pub effort: &'static [&'static str],
    pub label: Label,
    /// The options that take its tools for files, commands and the network
    /// away, with the text on standard input; or, in one line, why it cannot
    /// hold a chat that only talks.
    pub only_talks: Result<&'static [&'static str], &'static str>,
    /// How its stream is read; None where no reader is built.
    pub prints: Option<Prints>,
}

pub const TOOLS: [Tool; 5] = [
    // `--print` reads the prompt from standard input (`--input-format text`
    // is the default); stream-json needs `--verbose` beside it. `--tools ""`
    // leaves none of the built-in tools, which are all it has for files,
    // commands and the web; the rest keeps servers, plugins, hooks, skills
    // and the browser out, and has nobody answer a question for permission.
    Tool {
        provider: Provider::Claude,
        program: "claude",
        start: &[
            "--print",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "{options}",
        ],
        resume: &[
            "--print",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--resume",
            "{id}",
            "{options}",
        ],
        model: &["--model", "{}"],
        effort: &["--effort", "{}"],
        label: Label::Option("--name"),
        only_talks: Ok(&[
            "--tools",
            "",
            "--strict-mcp-config",
            "--safe-mode",
            "--disable-slash-commands",
            "--no-chrome",
            "--permission-prompts",
            "none",
        ]),
        prints: Some(Prints::Claude),
    },
    // `exec` reads the prompt from standard input for `-`. The effort is a
    // value of its configuration, not an option of its own. `exec resume`
    // takes an ID or a thread name, but nothing in `exec` sets a name.
    Tool {
        provider: Provider::Codex,
        program: "codex",
        start: &["exec", "--json", "--skip-git-repo-check", "{options}", "-"],
        resume: &[
            "exec",
            "resume",
            "--json",
            "--skip-git-repo-check",
            "{options}",
            "{id}",
            "-",
        ],
        model: &["-m", "{}"],
        effort: &["-c", "model_reasoning_effort={}"],
        label: Label::FirstLine,
        only_talks: Err(
            "its help has a sandbox for the commands it runs (--sandbox, and not for a session that is continued), and names no option that takes commands and files away",
        ),
        prints: Some(Prints::Codex),
    },
    Tool {
        provider: Provider::GeminiAg,
        program: "agy",
        start: &["--print", "--output-format", "stream-json", "{options}"],
        resume: &[
            "--print",
            "--output-format",
            "stream-json",
            "--conversation",
            "{id}",
            "{options}",
        ],
        model: &["--model", "{}"],
        effort: &["--effort", "{}"],
        label: Label::FirstLine,
        only_talks: Err(
            "its help has a sandbox for the terminal and a plan mode, and names no option that takes its tools away",
        ),
        prints: None,
    },
    Tool {
        provider: Provider::Grok,
        program: "grok",
        start: &["--single", "--output-format", "streaming-json", "{options}"],
        resume: &[
            "--single",
            "--output-format",
            "streaming-json",
            "--resume",
            "{id}",
            "{options}",
        ],
        model: &["--model", "{}"],
        effort: &["--reasoning-effort", "{}"],
        label: Label::FirstLine,
        only_talks: Err(
            "its help switches the web search off (--disable-web-search), and names neither a way to allow none of its tools for files and commands nor standard input for the prompt",
        ),
        prints: None,
    },
    // aider has no session IDs: it goes on from the history file in its
    // folder. `--chat-mode ask`, `--no-git`, `--dry-run`,
    // `--no-suggest-shell-commands` and `--no-detect-urls` would keep it
    // from files, commands and pages.
    Tool {
        provider: Provider::OpenRouter,
        program: "aider",
        start: &["--no-pretty", "--stream", "{options}"],
        resume: &[
            "--no-pretty",
            "--stream",
            "--restore-chat-history",
            "{options}",
        ],
        model: &["--model", "{}"],
        effort: &["--reasoning-effort", "{}"],
        label: Label::FirstLine,
        only_talks: Err(
            "its help takes a message as an argument or from a file (--message, --message-file), not from standard input, and continues from a file, not by an ID",
        ),
        prints: None,
    },
];

impl Tool {
    /// The arguments of one turn: of the session `session`, else of a new
    /// one that is called `label`.
    pub fn args(
        &self,
        session: Option<&str>,
        model: Option<&str>,
        effort: Option<&str>,
        label: Option<&str>,
    ) -> Vec<String> {
        let mut options = Vec::new();
        if let (Label::Option(flag), Some(label), None) = (self.label, label, session) {
            options.extend([flag.to_owned(), label.to_owned()]);
        }
        for (words, choice) in [(self.model, model), (self.effort, effort)] {
            if let Some(choice) = choice {
                options.extend(words.iter().map(|word| word.replace("{}", choice)));
            }
        }
        let talks = self.only_talks.unwrap_or_default();
        options.extend(talks.iter().map(|word| (*word).to_owned()));
        let form = match session {
            Some(_) => self.resume,
            None => self.start,
        };
        let mut args = Vec::new();
        for word in form {
            match *word {
                "{options}" => args.append(&mut options),
                word => args.push(word.replace("{id}", session.unwrap_or_default())),
            }
        }
        args
    }

    /// What goes to its standard input: the text, in a new session of a tool
    /// without a name for sessions behind a line of the label.
    pub fn input(&self, text: &str, label: Option<&str>) -> String {
        match (self.label, label) {
            (Label::FirstLine, Some(label)) => format!("{label}\n\n{text}"),
            _ => text.to_owned(),
        }
    }
}
