// SPDX-License-Identifier: BSD-3-Clause
use crate::words;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    ClaudeCode,
    Codex,
    Grok,
    GeminiAg,
    GeminiCli,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    Native(Agent),
    Launcher(Agent),
    Manual(Agent),
}

impl Entry {
    pub fn agent(self) -> Agent {
        match self {
            Self::Native(a) | Self::Launcher(a) | Self::Manual(a) => a,
        }
    }
}

/// The scripts by which Node starts an agent's CLI.
const LAUNCHERS: [(&str, Agent); 3] = [
    ("@anthropic-ai/claude-code/cli.js", Agent::ClaudeCode),
    ("@openai/codex/bin/codex.js", Agent::Codex),
    ("@google/gemini-cli/dist/index.js", Agent::GeminiCli),
];

fn launcher(script: &str) -> Option<Entry> {
    let path = script.replace('\\', "/").to_ascii_lowercase();
    let mut all = LAUNCHERS.iter();
    let (_, agent) = all.find(|(end, _)| {
        let folder = path.strip_suffix(end);
        folder.is_some_and(|folder| folder.is_empty() || folder.ends_with('/'))
    })?;
    Some(Entry::Launcher(*agent))
}

/// The agent a program is by its image and its arguments without argv[0]. Of
/// Node's only the script counts; an option not known here takes no value.
pub fn recognize(image: &str, args: &[&str]) -> Option<Entry> {
    let agent = match words::program(image).as_str() {
        "claude" => Agent::ClaudeCode,
        "codex" => Agent::Codex,
        "chatgpt" if codex_app(image) => Agent::Codex,
        "grok" => Agent::Grok,
        "grok bot" if grok_app(image) => Agent::Grok,
        "agy" => Agent::GeminiAg,
        "gemini" => Agent::GeminiCli,
        "node" => {
            let mut args = args.iter();
            while let Some(&arg) = args.next() {
                match arg {
                    "--" => return launcher(args.next()?),
                    "-r" | "--require" | "-e" | "--eval" | "-p" | "--print" => _ = args.next(),
                    _ if arg.starts_with('-') => {}
                    _ => return launcher(arg),
                }
            }
            return None;
        }
        _ => return None,
    };
    Some(Entry::Native(agent))
}

/// What the OS showed about one process: from a start event or a scan.
/// `argv` excludes argv[0]. Nothing here comes from a log or ledger.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Observed {
    pub pid: u32,
    pub parent: Option<u32>,
    pub image: String,
    pub argv: Vec<String>,
    pub cwd: Option<String>,
    pub title: Option<String>,
}

/// The observer's event shape. Scans are fed as a run of `Start`s.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// `None` command line: the process left before it was read; nothing is recorded.
    Start(Option<Observed>),
    Exit(u32),
    /// A remote destination (host name or address); corroborating only.
    Connect {
        pid: u32,
        remote: String,
    },
}

/// One recognised agent instance. `model`/`effort` absent show as '?'.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Instance {
    pub pid: u32,
    pub agent: String,
    pub client: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub task: Option<String>,
    pub evidence: Vec<String>,
}

fn program_name(agent: Agent) -> &'static str {
    match agent {
        Agent::ClaudeCode => "Claude",
        Agent::Codex => "Codex",
        Agent::Grok => "Grok",
        Agent::GeminiAg => "Gemini-AG",
        Agent::GeminiCli => "Gemini-CLI",
        Agent::Other => "?",
    }
}

fn client_name(agent: Agent) -> &'static str {
    match agent {
        Agent::ClaudeCode => "claude",
        Agent::Codex => "codex",
        Agent::Grok => "grok",
        Agent::GeminiAg => "agy",
        Agent::GeminiCli => "gemini",
        Agent::Other => "?",
    }
}

/// Whether an image is the Codex desktop app's: its program is called
/// ChatGPT, so only the package folder (`WindowsApps/OpenAI.Codex_.../app/`)
/// tells it from the ChatGPT app.
pub(crate) fn codex_app(image: &str) -> bool {
    let path = image.replace('\\', "/").to_ascii_lowercase();
    path.split_once("/windowsapps/openai.codex_")
        .is_some_and(|(_, rest)| rest.split('/').skip(1).eq(["app", "chatgpt.exe"]))
}

/// Whether an image is the Grok Bot desktop app's: its own file name in the
/// folder its installer makes, for the machine or for one user.
fn grok_app(image: &str) -> bool {
    let path = image.replace('\\', "/").to_ascii_lowercase();
    let folder = path.strip_suffix("/grok bot/grok bot.exe").unwrap_or("");
    let machine = folder.split_once(":/");
    machine.is_some_and(|(drive, at)| drive.len() == 1 && at == "program files")
        || folder.ends_with("/appdata/local/programs")
}

/// `aeon run ...`, by its image and arguments.
pub(crate) fn is_aeon_run(image: &str, argv: &[String]) -> bool {
    words::program(image) == "aeon" && argv.first().map(String::as_str) == Some("run")
}

/// A command shell. A collector reads its arguments only to tell a prompt a
/// person types at from a script; it is never an agent.
pub(crate) fn shell(image: &str) -> bool {
    matches!(
        words::program(image).as_str(),
        "cmd" | "powershell" | "pwsh" | "bash" | "sh" | "dash" | "zsh" | "fish" | "ksh" | "nu"
    )
}

/// Whether this is a desktop app's own process, not a run: the Claude app's
/// main process (its install folder) and Electron helpers (`--type=...`),
/// the Codex app's, the Grok Bot app's, or the server the Codex app and editors keep
/// (`codex app-server`). `argv` excludes argv[0].
pub fn desktop_app(image: &str, argv: &[String]) -> bool {
    match words::program(image).as_str() {
        "claude" => {
            let path = image.replace('\\', "/").to_ascii_lowercase();
            // `WindowsApps/<package>/app/`; the alias folder of the same
            // name (`Microsoft/WindowsApps/claude.exe`) holds no package.
            let packaged = path
                .split_once("/windowsapps/")
                .is_some_and(|(_, rest)| rest.split('/').nth(1) == Some("app"));
            packaged
                || path.contains("/anthropicclaude/")
                || path.contains(".app/contents/")
                || argv.iter().any(|a| a.starts_with("--type="))
        }
        "codex" => argv
            .iter()
            .find(|a| matches!(a.as_str(), "exec" | "app-server" | "exec-server"))
            .is_some_and(|a| a != "exec"),
        "chatgpt" => codex_app(image),
        "grok bot" => grok_app(image),
        _ => false,
    }
}

/// The search tools that an agent's CLI has built in. It runs itself as one
/// under that tool's name in argv[0]: `claude.exe` as `rg`.
const BUILT_IN: [&str; 3] = ["rg", "ugrep", "bfs"];

/// What a process is known as: its image, or the built-in tool it runs as.
pub(crate) fn known_as(image: String, argv0: &str) -> String {
    let name = words::program(argv0);
    match BUILT_IN.contains(&name.as_str()) {
        true => name,
        false => image,
    }
}

/// The agent an image is, unless its command says that it runs as such a tool:
/// that is an agent's helper.
pub(crate) fn unless_a_tool(
    command: Option<&crate::Command>,
    entry: impl FnOnce() -> Option<Entry>,
) -> Option<Entry> {
    let tool = command.is_some_and(|c| BUILT_IN.contains(&c.image.as_str()));
    if tool { None } else { entry() }
}

/// The CLIs that host sessions of their own.
pub(crate) fn native_client(client: &str) -> bool {
    matches!(client, "claude" | "codex" | "grok" | "agy" | "gemini")
}

/// Whether a collector should read this image's full argv, cwd and title.
pub fn candidate(image: &str) -> bool {
    let name = words::program(image);
    name.starts_with("python")
        || matches!(
            name.as_str(),
            "node"
                | "py"
                | "uv"
                | "uvx"
                | "pipx"
                | "aider"
                | "aeon"
                | "claude"
                | "codex"
                | "chatgpt"
                | "grok"
                | "grok bot"
                | "agy"
                | "gemini"
        )
}

/// `aeon run --agent X [--task T]`: the agent and task it names.
fn aeon_run(p: &Observed) -> Option<(String, Option<String>)> {
    if !is_aeon_run(&p.image, &p.argv) {
        return None;
    }
    let mut agent = None;
    let mut task = None;
    let mut it = p.argv[1..].iter();
    while let Some(a) = it.next() {
        if a == "--" {
            break;
        }
        let (key, inline) = match a.split_once('=') {
            Some((k, v)) => (k, Some(v.to_owned())),
            None => (a.as_str(), None),
        };
        match key {
            "--agent" => agent = inline.or_else(|| it.next().cloned()),
            "--task" => task = inline.or_else(|| it.next().cloned()),
            _ => {}
        }
    }
    Some((
        agent.filter(|a| !a.is_empty())?,
        task.filter(|t| !t.is_empty()),
    ))
}

/// The client program, from the executable or the script it runs.
fn client(p: &Observed) -> Option<(String, Option<Agent>)> {
    let name = words::program(&p.image);
    let args: Vec<&str> = p.argv.iter().map(String::as_str).collect();
    if let Some(entry) = recognize(&p.image, &args) {
        let agent = entry.agent();
        return Some((client_name(agent).into(), Some(agent)));
    }
    let script = |args: &[String]| -> Option<String> {
        let mut it = args.iter();
        while let Some(a) = it.next() {
            if a == "-m" {
                return it.next().map(|m| m.to_ascii_lowercase());
            }
            if a.starts_with('-') {
                continue;
            }
            return Some(words::program(a));
        }
        None
    };
    let target = match name.as_str() {
        "aider" => Some("aider".to_owned()),
        "uvx" => script(&p.argv),
        "uv" | "pipx" => match p.argv.split_first() {
            Some((cmd, rest)) if cmd == "run" || cmd == "tool" => {
                let rest = if cmd == "tool" {
                    rest.strip_prefix(&["run".to_owned()][..])?
                } else {
                    rest
                };
                script(rest)
            }
            _ => None,
        },
        n if n.starts_with("python") || n == "py" => script(&p.argv),
        _ => None,
    }?;
    match target.as_str() {
        "aider" | "aider.main" | "aider-chat" => Some(("aider".into(), None)),
        "or-capture.py" | "or-capture" => Some(("or-capture".into(), None)),
        _ => None,
    }
}

/// The model and the effort that a command line asks for.
pub(crate) fn asked(argv: &[String]) -> (Option<String>, Option<String>) {
    let (mut model, mut effort) = (None, None);
    let mut words = argv.iter().peekable();
    while let Some(word) = words.next() {
        let (flag, joined) = match word.split_once('=') {
            Some((flag, value)) if flag.starts_with('-') => (flag, Some(value.to_owned())),
            _ => (word.as_str(), None),
        };
        let value = || joined.or_else(|| words.next_if(|w| !w.starts_with('-')).cloned());
        let (slot, value) = match flag {
            "--model" | "-m" => (&mut model, value()),
            "--effort" | "--reasoning-effort" => (&mut effort, value()),
            "-c" | "--config" => match value().as_deref().and_then(|v| v.split_once('=')) {
                Some(("model", v)) => (&mut model, Some(v.to_owned())),
                Some(("model_reasoning_effort", v)) => (&mut effort, Some(v.to_owned())),
                _ => continue,
            },
            _ => continue,
        };
        // Aider's `-m` is a message: a model is one word.
        if let Some(v) = value.filter(|v| !v.contains(char::is_whitespace)) {
            *slot = Some(v.trim_matches(['"', '\'']).to_owned());
        }
    }
    // `default` leaves the choice to the client: no model was named.
    let keep = |v: Option<String>| v.filter(|v| !v.is_empty() && v != "default");
    (keep(model), keep(effort))
}

/// `openrouter/<vendor>/<model>`: the agent string from the model slug.
fn router_agent(model: &str) -> Option<String> {
    let mut parts = model.split('/');
    if parts.next()? != "openrouter" {
        return None;
    }
    let (_vendor, slug) = (parts.next()?, parts.next()?);
    let word: String = slug
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect();
    let mut chars = word.chars();
    let first = chars.next()?.to_ascii_uppercase();
    Some(format!("{first}{}-OR", chars.as_str()))
}

/// T#### ids (T + 3..5 digits + one optional lowercase letter) in `text`.
pub(crate) fn task_ids(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let mut out: Vec<String> = Vec::new();
    for i in 0..b.len() {
        if b[i] != b'T' || (i > 0 && b[i - 1].is_ascii_alphanumeric()) {
            continue;
        }
        let digits = b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
        if !(3..=5).contains(&digits) {
            continue;
        }
        let mut end = i + 1 + digits;
        if b.get(end).is_some_and(u8::is_ascii_lowercase)
            && !b.get(end + 1).is_some_and(u8::is_ascii_alphanumeric)
        {
            end += 1;
        }
        if b.get(end).is_some_and(u8::is_ascii_alphanumeric) {
            continue;
        }
        let id = text[i..end].to_owned();
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// The first task id a title or description names: what it is about.
pub fn task_id(text: &str) -> Option<String> {
    task_ids(text).into_iter().next()
}

/// One level's answer: one id, or none when absent or conflicting.
enum Level {
    Absent,
    One(String),
    Conflict,
}

fn level<'a>(texts: impl IntoIterator<Item = &'a str>) -> Level {
    let mut ids: Vec<String> = Vec::new();
    for t in texts {
        for id in task_ids(t) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    match ids.len() {
        0 => Level::Absent,
        1 => Level::One(ids.remove(0)),
        _ => Level::Conflict,
    }
}

const API_HOSTS: [&str; 6] = [
    "openrouter.ai",
    "anthropic.com",
    "openai.com",
    "chatgpt.com",
    "x.ai",
    "googleapis.com",
];

/// Classify `process` given its ancestors (nearest first) and the remote
/// destinations it connected to. Unrecognised processes give `None`.
pub fn classify(
    process: &Observed,
    ancestors: &[&Observed],
    remotes: &[String],
) -> Option<Instance> {
    let run = ancestors
        .iter()
        .find_map(|a| aeon_run(a).map(|r| (a.pid, r)));
    let (client, native) = match client(process) {
        Some(_) if run.is_none() && desktop_app(&process.image, &process.argv) => return None,
        Some(c) => c,
        // An unrecognised program directly under `aeon run` is still its agent.
        None if run.is_some() && process.parent == run.as_ref().map(|r| r.0) => {
            (words::program(&process.image), None)
        }
        None => return None,
    };
    let mut evidence = Vec::new();
    let (mut model, mut effort) = asked(&process.argv);
    // Flags may sit on a shim or launcher between the run and the client.
    for a in ancestors {
        if model.is_some() && effort.is_some() {
            break;
        }
        // Another client's flags are about its own model.
        if aeon_run(a).is_some()
            || self::client(a).is_some_and(|(c, _)| native_client(&c) && c != client)
        {
            break;
        }
        let (m, e) = asked(&a.argv);
        if model.is_none() {
            model = m;
        }
        if effort.is_none() {
            effort = e;
        }
    }
    let agent = if let Some((pid, (agent, _))) = &run {
        evidence.push(format!("aeon run pid {pid}"));
        agent.clone()
    } else if let Some(a) = model.as_deref().and_then(router_agent) {
        evidence.push(format!("model {}", model.as_deref().unwrap_or_default()));
        a
    } else if let Some(a) = native {
        program_name(a).to_owned()
    } else if client == "aider" || client == "or-capture" {
        "OpenRouter".to_owned()
    } else {
        return None;
    };
    evidence.push(format!("client {client} pid {}", process.pid));
    for r in remotes {
        let host = r.rsplit_once(':').map_or(r.as_str(), |(h, _)| h);
        if API_HOSTS
            .iter()
            .any(|d| host == *d || host.ends_with(&format!(".{d}")))
        {
            let e = format!("net {host}");
            if !evidence.contains(&e) {
                evidence.push(e);
            }
        }
    }
    let task = (|| {
        // The run's own `--task`, given as TASK or TASK::PROJECT: events and
        // the view are keyed by the bare ID.
        if let Some((_, (_, Some(t)))) = &run {
            let id = t.split_once("::").map_or(t.as_str(), |(id, _)| id);
            if crate::protocol::a2a::valid_id(id) {
                return Some(id.to_owned());
            }
        }
        let parent = ancestors.first().map(|p| &p.argv);
        let levels: [Box<dyn Fn() -> Level>; 3] = [
            Box::new(|| level(process.argv.iter().map(String::as_str))),
            Box::new(|| {
                let cwd = process.cwd.as_deref().unwrap_or_default();
                level(cwd.split(['/', '\\']))
            }),
            Box::new(|| level(parent.into_iter().flatten().map(String::as_str))),
        ];
        for l in levels {
            match l() {
                Level::Absent => continue,
                Level::One(id) => return Some(id),
                Level::Conflict => return None,
            }
        }
        None
    })();
    Some(Instance {
        pid: process.pid,
        agent,
        client,
        model: model.map(|m| {
            m.strip_prefix("openrouter/")
                .map_or(m.clone(), str::to_owned)
        }),
        effort,
        task,
        evidence,
    })
}

/// Processes known from start events or scans, and their destinations.
#[derive(Debug, Default)]
pub struct Observations {
    processes: std::collections::BTreeMap<u32, Observed>,
    remotes: std::collections::BTreeMap<u32, Vec<String>>,
}

impl Observations {
    pub fn apply(&mut self, event: Event) {
        match event {
            Event::Start(Some(p)) => {
                self.remotes.remove(&p.pid);
                self.processes.insert(p.pid, p);
            }
            Event::Start(None) => {}
            Event::Exit(pid) => {
                self.processes.remove(&pid);
                self.remotes.remove(&pid);
            }
            Event::Connect { pid, remote } => {
                if self.processes.contains_key(&pid) {
                    let list = self.remotes.entry(pid).or_default();
                    if list.len() < 64 && !list.contains(&remote) {
                        list.push(remote);
                    }
                }
            }
        }
    }

    /// The process recorded under `pid`, if any.
    pub fn known(&self, pid: u32) -> Option<&Observed> {
        self.processes.get(&pid)
    }

    /// Every recorded pid.
    pub fn pids(&self) -> Vec<u32> {
        self.processes.keys().copied().collect()
    }

    fn ancestors(&self, pid: u32) -> Vec<&Observed> {
        let mut out = Vec::new();
        let mut next = self.processes.get(&pid).and_then(|p| p.parent);
        while let Some(parent) = next {
            let Some(p) = self.processes.get(&parent) else {
                break;
            };
            if out.len() >= 64 || out.iter().any(|o: &&Observed| o.pid == p.pid) {
                break;
            }
            out.push(p);
            next = p.parent;
        }
        out
    }

    pub fn classify(&self, pid: u32) -> Option<Instance> {
        let p = self.processes.get(&pid)?;
        let ancestors = self.ancestors(pid);
        let remotes = self.remotes.get(&pid).map_or(&[][..], Vec::as_slice);
        classify(p, &ancestors, remotes)
    }

    /// One instance per tree: the outermost recognised process.
    pub fn instances(&self) -> Vec<Instance> {
        self.processes
            .keys()
            .filter_map(|&pid| self.outermost(pid))
            .collect()
    }

    /// `pid`'s instance, unless a recognised ancestor already holds the tree.
    /// Another agent started from a CLI's session is a run of its own.
    pub fn outermost(&self, pid: u32) -> Option<Instance> {
        let found = self.classify(pid)?;
        let nested = self
            .ancestors(pid)
            .iter()
            .filter_map(|a| self.classify(a.pid))
            .any(|a| a.agent == found.agent || !native_client(&a.client));
        (!nested).then_some(found)
    }
}

/// Feed a collected snapshot's command data as start events.
pub fn from_snapshot(snapshot: &crate::Snapshot) -> Observations {
    let mut o = Observations::default();
    for (&pid, p) in &snapshot.processes {
        o.apply(Event::Start(p.command.as_ref().map(|c| Observed {
            pid,
            parent: p.parent,
            image: c.image.clone(),
            argv: c.argv.clone(),
            cwd: c.cwd.clone(),
            title: c.title.clone(),
        })));
        for s in p.sockets.iter().flatten() {
            if let Some(remote) = s.remote {
                o.apply(Event::Connect {
                    pid,
                    remote: remote.to_string(),
                });
            }
        }
    }
    o
}

/// Split a Windows command line the way the C runtime does (argv[0] kept).
pub fn split_windows(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = cmd.chars().peekable();
    let mut first = true;
    loop {
        while chars.peek().is_some_and(|c| *c == ' ' || *c == '\t') {
            chars.next();
        }
        if chars.peek().is_none() {
            break;
        }
        let mut word = String::new();
        let mut quoted = false;
        if first {
            // argv[0]: quotes toggle, backslashes are literal.
            for c in chars.by_ref() {
                match c {
                    '"' => quoted = !quoted,
                    ' ' | '\t' if !quoted => break,
                    c => word.push(c),
                }
            }
            first = false;
            out.push(word);
            continue;
        }
        loop {
            let mut slashes = 0;
            while chars.peek() == Some(&'\\') {
                chars.next();
                slashes += 1;
            }
            match chars.peek() {
                Some('"') => {
                    word.extend(std::iter::repeat_n('\\', slashes / 2));
                    chars.next();
                    if slashes % 2 == 1 {
                        word.push('"');
                    } else if quoted && chars.peek() == Some(&'"') {
                        chars.next();
                        word.push('"');
                    } else {
                        quoted = !quoted;
                    }
                }
                Some(&c) if !quoted && (c == ' ' || c == '\t') => {
                    word.extend(std::iter::repeat_n('\\', slashes));
                    break;
                }
                Some(&c) => {
                    word.extend(std::iter::repeat_n('\\', slashes));
                    word.push(c);
                    chars.next();
                }
                None => {
                    word.extend(std::iter::repeat_n('\\', slashes));
                    break;
                }
            }
        }
        out.push(word);
        if out.len() >= 4096 {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_names_ignore_case() {
        assert_eq!(
            recognize("Claude", &[]),
            Some(Entry::Native(Agent::ClaudeCode))
        );
        assert_eq!(
            recognize("CODEX.exe", &[]),
            Some(Entry::Native(Agent::Codex))
        );
        assert_eq!(recognize("Agy", &[]), Some(Entry::Native(Agent::GeminiAg)));
    }

    #[test]
    fn a_cli_that_runs_as_its_search_tool_is_no_agent() {
        // Claude keeps one of these open for as long as a session lasts.
        let known = |line: &str| known_as("C:\\x\\claude.exe".into(), &split_windows(line)[0]);
        assert_eq!(known("rg --ant-search-server"), "rg");
        assert_eq!(known(r#""C:\y\ugrep.exe" -r x"#), "ugrep");
        for other in ["claude", r#""C:\x\claude.exe" -p rg"#, "2.1.354"] {
            assert_eq!(known(other), "C:\\x\\claude.exe", "{other}");
        }
        let entry = |image: &str| {
            let command = crate::Command {
                image: image.into(),
                ..Default::default()
            };
            unless_a_tool(Some(&command), || recognize("claude.exe", &[]))
        };
        assert_eq!(entry("rg"), None);
        assert!(entry("C:\\x\\claude.exe").is_some());
        assert!(unless_a_tool(None, || recognize("claude", &[])).is_some());
    }

    #[test]
    fn native_path_with_both_separators() {
        assert_eq!(
            recognize("/opt\\bin/Grok", &[]),
            Some(Entry::Native(Agent::Grok))
        );
    }

    #[test]
    fn node_launchers() {
        assert_eq!(
            recognize("node", &["--", "/x/@openai/codex/bin/codex.js"]),
            Some(Entry::Launcher(Agent::Codex))
        );
        assert_eq!(
            recognize("node", &["/y/@anthropic-ai/claude-code/cli.js"]),
            Some(Entry::Launcher(Agent::ClaudeCode))
        );
    }

    #[test]
    fn node_option_first_is_unknown() {
        assert_eq!(recognize("node", &["--inspect", "x"]), None);
    }

    #[test]
    fn node_launchers_with_options() {
        assert_eq!(
            recognize(
                "node",
                &["--inspect", "/x/@anthropic-ai/claude-code/cli.js"]
            ),
            Some(Entry::Launcher(Agent::ClaudeCode))
        );
        assert_eq!(
            recognize(
                "node",
                &["-r", "ts-node/register", "/y/@openai/codex/bin/codex.js"]
            ),
            Some(Entry::Launcher(Agent::Codex))
        );
    }

    #[test]
    fn node_gemini_cli_launcher() {
        assert_eq!(
            recognize("node", &["/z/@google/gemini-cli/dist/index.js"]),
            Some(Entry::Launcher(Agent::GeminiCli))
        );
    }

    #[test]
    fn node_launcher_names_require_a_path_component_boundary() {
        for script in [
            "/x/not-@openai/codex/bin/codex.js",
            "/x/@openai/codex/bin/codex.js.backup",
            "C:\\x\\@google\\gemini-cli\\dist\\index.js.old",
        ] {
            assert_eq!(recognize("node", &[script]), None, "{script}");
        }
    }

    #[test]
    fn node_launcher_windows_path_is_recognized_case_insensitively() {
        assert_eq!(
            recognize(
                "C:\\Program Files\\NODE.EXE",
                &["C:\\Users\\me\\node_modules\\@OpenAI\\Codex\\bin\\codex.js"]
            ),
            Some(Entry::Launcher(Agent::Codex))
        );
    }

    #[test]
    fn renamed_binary_not_recognized() {
        assert_eq!(recognize("my-claude", &[]), None);
    }

    #[test]
    fn unknown_image() {
        assert_eq!(recognize("Slack.exe", &[]), None);
    }

    fn proc(pid: u32, parent: u32, image: &str, argv: &[&str], cwd: &str) -> Event {
        Event::Start(Some(Observed {
            pid,
            parent: Some(parent),
            image: image.into(),
            argv: argv.iter().map(|a| (*a).to_owned()).collect(),
            cwd: (!cwd.is_empty()).then(|| cwd.into()),
            title: None,
        }))
    }

    fn tree(events: Vec<Event>) -> Observations {
        let mut o = Observations::default();
        for e in events {
            o.apply(e);
        }
        o
    }

    #[test]
    fn only_a_program_called_aeon_is_a_run() {
        let run = ["run".to_owned()];
        for image in ["aeon", "/usr/bin/aeon", "C:\\bin\\AEON.exe"] {
            assert!(is_aeon_run(image, &run), "{image}");
        }
        assert!(!is_aeon_run("aeon", &["top".to_owned()]));
        for image in ["aeons", "former", "C:\\aeon\\other.exe"] {
            assert!(!is_aeon_run(image, &run), "{image}");
        }
    }

    #[test]
    fn aeon_run_nemotron_aider_tree() {
        let o = tree(vec![
            proc(
                10,
                1,
                "C:\\bin\\aeon.exe",
                &[
                    "run",
                    "--agent",
                    "Nemotron-OR",
                    "--task",
                    "T1450",
                    "--",
                    "uv",
                    "run",
                    "aider",
                ],
                "C:\\w",
            ),
            proc(
                11,
                10,
                "uv.exe",
                &[
                    "run",
                    "aider",
                    "--model",
                    "openrouter/nvidia/nemotron-3-super",
                    "--reasoning-effort",
                    "high",
                ],
                "C:\\w",
            ),
            proc(
                12,
                11,
                "python.exe",
                &[
                    "-m",
                    "aider",
                    "--model",
                    "openrouter/nvidia/nemotron-3-super",
                ],
                "C:\\w\\T9999",
            ),
            Event::Connect {
                pid: 12,
                remote: "openrouter.ai:443".into(),
            },
        ]);
        let i = o.classify(12).unwrap();
        assert_eq!(i.agent, "Nemotron-OR");
        assert_eq!(i.client, "aider");
        assert_eq!(i.model.as_deref(), Some("nvidia/nemotron-3-super"));
        assert_eq!(i.effort.as_deref(), Some("high"));
        assert_eq!(i.task.as_deref(), Some("T1450"));
        assert!(i.evidence.iter().any(|e| e == "net openrouter.ai"));
        let all = o.instances();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].pid, 11);
        assert_eq!(all[0].agent, "Nemotron-OR");
    }

    #[test]
    fn a_runs_task_is_its_id_without_the_project() {
        let task = |given: &str, cwd: &str| {
            let run = [
                "run",
                "--agent",
                "Codex-Sol",
                "--task",
                given,
                "--",
                "codex",
            ];
            tree(vec![
                proc(10, 1, "C:\\bin\\aeon.exe", &run, "C:\\w"),
                proc(11, 10, "codex.exe", &["exec", "-m", "model-a"], cwd),
            ])
            .classify(11)
            .unwrap()
            .task
        };
        let folder = "C:\\w\\wt-codex-sol-T77002-parser-retry\\";
        assert_eq!(task("T77001::App", folder).as_deref(), Some("T77001"));
        assert_eq!(task("T77001", folder).as_deref(), Some("T77001"));
        // Any ID the protocol takes, not only a T number.
        assert_eq!(
            task("fix-parser::App", "C:\\w").as_deref(),
            Some("fix-parser")
        );
        // A value that is no ID leaves it to the folder.
        assert_eq!(task("::App", folder).as_deref(), Some("T77002"));
    }

    #[test]
    fn slug_names_agent_without_run() {
        let o = tree(vec![proc(
            5,
            1,
            "/usr/bin/python3.12",
            &[
                "/home/u/.local/bin/aider",
                "--model=openrouter/nvidia/nemotron-nano",
            ],
            "/w/T1203b",
        )]);
        let i = o.classify(5).unwrap();
        assert_eq!(i.agent, "Nemotron-OR");
        assert_eq!(i.effort, None);
        assert_eq!(i.model.as_deref(), Some("nvidia/nemotron-nano"));
        assert_eq!(i.task.as_deref(), Some("T1203b"));
        let capture = tree(vec![proc(
            6,
            1,
            "python",
            &["tools/or-capture.py", "-m", "openrouter/z-ai/glm-4.6"],
            "",
        )]);
        assert_eq!(capture.classify(6).unwrap().agent, "Glm-OR");
    }

    #[test]
    fn grok_and_codex_effort_flags() {
        let o = tree(vec![
            proc(
                7,
                1,
                "grok",
                &["--model", "grok-4", "--reasoning-effort=low"],
                "",
            ),
            proc(
                8,
                1,
                "codex.exe",
                &[
                    "exec",
                    "-c",
                    "model=gpt-6.3-astra",
                    "-c",
                    "model_reasoning_effort=\"xhigh\"",
                    "T1400 fix",
                ],
                "",
            ),
            proc(9, 1, "claude", &["-p", "hi"], ""),
        ]);
        let g = o.classify(7).unwrap();
        assert_eq!(
            (g.agent.as_str(), g.model.as_deref(), g.effort.as_deref()),
            ("Grok", Some("grok-4"), Some("low"))
        );
        let c = o.classify(8).unwrap();
        assert_eq!(
            (c.agent.as_str(), c.model.as_deref(), c.effort.as_deref()),
            ("Codex", Some("gpt-6.3-astra"), Some("xhigh"))
        );
        assert_eq!(c.task.as_deref(), Some("T1400"));
        let cl = o.classify(9).unwrap();
        assert_eq!(
            (cl.agent.as_str(), cl.model.as_deref(), cl.task.as_deref()),
            ("Claude", None, None)
        );
    }

    #[test]
    fn a_desktop_apps_processes_are_no_runs_and_do_not_hide_its_sessions() {
        let app = "C:\\Program Files\\WindowsApps\\Claude_1.0_x64__abc\\app\\claude.exe";
        let cli = "C:\\Users\\u\\AppData\\Roaming\\Claude\\claude-code\\2.0.0\\claude.exe";
        let server =
            "C:\\Program Files\\WindowsApps\\OpenAI.Codex_1_x64__abc\\app\\resources\\codex.exe";
        let o = tree(vec![
            proc(50, 1, app, &[], ""),
            proc(51, 50, app, &["--type=utility"], ""),
            proc(52, 50, "claude.exe", &["--type=renderer"], ""),
            proc(53, 51, cli, &["--model=default", "--resume=x"], "/w"),
            proc(54, 51, cli, &["--model=model-a", "--effort=low"], "/w"),
            proc(60, 1, server, &["-c", "a=b", "app-server"], ""),
            proc(61, 1, server, &["exec-server", "--remote", "x"], ""),
            // A run of the same program, started from session 54.
            proc(62, 54, server, &["exec", "T77001 app-server"], "/w"),
        ]);
        let runs = o.instances();
        let got: Vec<_> = runs
            .iter()
            .map(|i| (i.pid, i.agent.as_str(), i.model.as_deref()))
            .collect();
        assert_eq!(
            got,
            [
                (53, "Claude", None),
                (54, "Claude", Some("model-a")),
                (62, "Codex", None)
            ]
        );
        // The Codex app's program is called ChatGPT: only its own package counts.
        let codex = "C:\\Program Files\\WindowsApps\\OpenAI.Codex_1_x64__abc\\app\\ChatGPT.exe";
        assert_eq!(recognize(codex, &[]), Some(Entry::Native(Agent::Codex)));
        assert!(desktop_app(codex, &[]) && candidate("ChatGPT.exe"));
        for other in [
            "ChatGPT.exe",
            "C:\\Program Files\\WindowsApps\\OpenAI.ChatGPT_1_x64__abc\\app\\ChatGPT.exe",
            "C:\\Users\\u\\OpenAI.Codex_1\\app\\ChatGPT.exe",
            "C:\\Program Files\\WindowsApps\\OpenAI.Codex_1_x64__abc\\app\\resources\\ChatGPT.exe",
        ] {
            assert_eq!(recognize(other, &[]), None, "{other}");
            assert!(!desktop_app(other, &[]), "{other}");
        }
        // The Grok Bot app and its helpers, only from where it installs itself.
        let bot = "C:\\Program Files\\Grok Bot\\Grok Bot.exe";
        let own = "C:\\Users\\u\\AppData\\Local\\Programs\\Grok Bot\\Grok Bot.exe";
        for app in [bot, own] {
            assert_eq!(recognize(app, &[]), Some(Entry::Native(Agent::Grok)));
            assert!(desktop_app(app, &["--type=gpu-process".into()]));
        }
        // The collector sees a file name first, and asks for the path then.
        assert!(candidate("Grok Bot.exe") && !candidate("Grok Bot Helper.exe"));
        let o = tree(vec![
            proc(70, 1, bot, &[], ""),
            proc(71, 70, bot, &["--type=renderer"], ""),
        ]);
        assert!(o.instances().is_empty());
        for other in [
            "Grok Bot.exe",
            "C:\\Program Files\\Grok Bot 2\\Grok Bot.exe",
            "C:\\Program Files\\Grok Bot\\Grok Bots.exe",
            "C:\\Program Files\\Grok Bot\\Uninstall Grok Bot.exe",
            "C:\\Program Files\\Grok Bot\\resources\\Grok Bot.exe",
            "C:\\Users\\u\\Downloads\\Grok Bot\\Grok Bot.exe",
            "C:\\Users\\u\\Program Files\\Grok Bot\\Grok Bot.exe",
        ] {
            assert_eq!(recognize(other, &[]), None, "{other}");
            assert!(!desktop_app(other, &[]), "{other}");
        }
        // The Store's alias folder is the CLI's, not the app's.
        let alias = "C:\\Users\\u\\AppData\\Local\\Microsoft\\WindowsApps\\claude.exe";
        assert!(!desktop_app(alias, &[]));
        assert!(desktop_app(
            "/Applications/Claude.app/Contents/MacOS/Claude",
            &[]
        ));
    }

    #[test]
    fn a_title_gives_the_first_task_id_it_names() {
        assert_eq!(task_id("Coder: T77001a parser").as_deref(), Some("T77001a"));
        assert_eq!(
            task_id("Review T77001 and T77002").as_deref(),
            Some("T77001")
        );
        assert_eq!(
            task_id("T77002 fix, T77001 view").as_deref(),
            Some("T77002")
        );
        assert_eq!(task_id("merge example 0.2"), None);
    }

    #[test]
    fn conflicting_ids_give_no_task() {
        let o = tree(vec![
            proc(20, 1, "bash", &["-c", "T1111"], ""),
            proc(21, 20, "codex", &["briefs/T1450.md", "T1451"], "/w/T1452"),
            proc(22, 20, "codex", &[], "/a/T1450/b/T1451"),
            proc(23, 20, "codex", &[], "/a/T12345678/x"),
        ]);
        assert_eq!(o.classify(21).unwrap().task, None);
        assert_eq!(o.classify(22).unwrap().task, None);
        // No id at argv or cwd level: the parent's command line.
        assert_eq!(o.classify(23).unwrap().task.as_deref(), Some("T1111"));
    }

    #[test]
    fn events_unread_exit_and_unknown() {
        let mut o = tree(vec![
            Event::Start(None),
            proc(30, 1, "notepad.exe", &["T1450"], ""),
        ]);
        assert!(o.classify(30).is_none());
        o.apply(proc(31, 1, "agy", &[], ""));
        assert_eq!(o.classify(31).unwrap().agent, "Gemini-AG");
        o.apply(Event::Exit(31));
        assert!(o.classify(31).is_none());
        o.apply(Event::Connect {
            pid: 31,
            remote: "x.ai:443".into(),
        });
        assert!(o.instances().is_empty());
    }

    #[test]
    fn network_alone_recognises_nothing() {
        let o = tree(vec![
            proc(40, 1, "curl", &[], ""),
            Event::Connect {
                pid: 40,
                remote: "openrouter.ai:443".into(),
            },
        ]);
        assert!(o.classify(40).is_none());
    }

    #[test]
    fn windows_command_lines_split() {
        assert_eq!(
            split_windows(r#""C:\Program Files\py.exe" -m aider "a b" c\\"d" e\"f"#),
            vec![
                r"C:\Program Files\py.exe",
                "-m",
                "aider",
                "a b",
                r"c\d",
                "e\"f"
            ]
        );
        assert!(split_windows("   ").is_empty());
    }
}
