// SPDX-License-Identifier: BSD-3-Clause
//! What a process is: an agent, a tool that builds or tests, or neither.
//! Names and arguments are looked at and not kept.
use super::Kind;
use crate::{Agent, Command, Entry, Event, Observations, Observed, Pid, words::program};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Role {
    pub entry: Option<Entry>,
    /// A desktop app's own process: its window, not a run.
    pub window: bool,
    pub tool: Option<Tool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Build,
    Benchmark,
    Test,
}

impl From<Tool> for Kind {
    fn from(tool: Tool) -> Self {
        match tool {
            Tool::Build => Self::Build,
            Tool::Benchmark => Self::Benchmark,
            Tool::Test => Self::Test,
        }
    }
}

/// Programs that only build. Those that stay on as servers are left out:
/// they would count as a build long after it.
const BUILDERS: [&str; 31] = [
    "rustc", "cl", "link", "lld", "lld-link", "ld", "ld.lld", "mold", "collect2", "cc1", "cc1plus",
    "cc1obj", "gcc", "g++", "cc", "c++", "clang", "clang++", "clang-cl", "as", "make", "gmake",
    "nmake", "ninja", "cmake", "msbuild", "javac", "kotlinc", "tsc", "swiftc", "ghc",
];

/// Programs that only test.
const TESTERS: [&str; 5] = [
    "ctest",
    "pytest",
    "py.test",
    "cargo-nextest",
    "vstest.console",
];

/// Programs that do the one or the other by their first word.
const DRIVERS: [&str; 11] = [
    "cargo", "go", "dotnet", "npm", "pnpm", "yarn", "bun", "mvn", "gradle", "swift", "zig",
];

/// Whether the arguments of this program say what it does.
pub fn asks(image: &str) -> bool {
    crate::candidate(image) || DRIVERS.contains(&program(image).as_str())
}

/// Those that run a script of the project's by its name.
const RUNNERS: [&str; 5] = ["npm", "npm-cli", "pnpm", "yarn", "bun"];

/// The first word that is no switch: `cargo +nightly test` says `test`.
fn verb(args: &[String]) -> Option<&str> {
    let words = args.iter().map(String::as_str);
    let mut words = words.filter(|a| !a.starts_with(['-', '+']));
    words.next()
}

fn driven(program: &str, args: &[String]) -> Option<Tool> {
    let runner = RUNNERS.contains(&program);
    let mut word = verb(args)?;
    // `npm run test:unit`
    if runner && word == "run" {
        let at = args.iter().position(|a| a == "run")?;
        word = verb(&args[at + 1..])?;
    }
    // `gradle :app:test`
    let is = |known: &[&str]| word.split([':', '-']).any(|part| known.contains(&part));
    if is(&["test", "tests", "nextest", "t"]) {
        return Some(Tool::Test);
    }
    if is(&["bench"]) {
        return Some(Tool::Benchmark);
    }
    let own = [
        "b", "check", "c", "clippy", "doc", "run", "r", "install", "rustc", "msbuild", "publish",
        "package", "assemble", "vet",
    ];
    (is(&["build", "compile"]) || !runner && is(&own)).then_some(Tool::Build)
}

/// What a script does that Node or Python runs, by the script's own name.
fn scripted(args: &[String]) -> Option<Tool> {
    let module = args.iter().position(|a| a == "-m");
    let at = module.map(|i| i + 1);
    let at = at.or_else(|| args.iter().position(|a| !a.starts_with('-')))?;
    let script = args.get(at)?;
    let file = program(script);
    let stem = file.split('.').next().unwrap_or(&file);
    match stem {
        "pytest" | "unittest" | "tox" | "nox" | "jest" | "vitest" | "mocha" => Some(Tool::Test),
        "tsc" | "webpack" | "rollup" => Some(Tool::Build),
        "npm-cli" | "pnpm" | "yarn" => driven(stem, &args[at + 1..]),
        _ => None,
    }
}

pub fn tool(image: &str, args: &[String]) -> Option<Tool> {
    let name = program(image);
    let name = name.as_str();
    if BUILDERS.contains(&name) {
        return Some(Tool::Build);
    }
    if TESTERS.contains(&name) {
        return Some(Tool::Test);
    }
    if DRIVERS.contains(&name) {
        return driven(name, args);
    }
    match name {
        "aeon" => {
            let first = args.first().map(String::as_str);
            matches!(first, Some("bench" | "tune")).then_some(Tool::Benchmark)
        }
        "node" | "py" => scripted(args),
        n if n.starts_with("python") => scripted(args),
        _ => None,
    }
}

/// The role by what one process shows. `image` is its name in the list,
/// `command` more of it where that could be read.
pub fn role(image: &str, command: Option<&Command>) -> Role {
    let args = command.map_or(&[][..], |c| &c.argv);
    let two: Vec<_> = args.iter().take(2).map(String::as_str).collect();
    let path = command.map_or(image, |c| &c.image);
    let tool = tool(image, args);
    let entry = crate::recognition::unless_a_tool(command, || {
        crate::recognize(image, &two).or_else(|| crate::recognize(path, &two))
    });
    // What `aeon bench` itself builds and tests is an agent's work.
    let entry = entry.or_else(|| {
        let bench = tool == Some(Tool::Benchmark) && program(image) == "aeon";
        bench.then_some(Entry::Manual(Agent::Other))
    });
    Role {
        entry,
        window: crate::desktop_app(path, args),
        tool,
    }
}

/// Roles by process, so that each is asked for its arguments once.
#[derive(Default)]
pub struct Known {
    roles: BTreeMap<Pid, (u64, String, Role)>,
    seen: Observations,
    agents: BTreeMap<Pid, String>,
    changed: bool,
}

impl Known {
    /// The role of the process `pid` that began at `start` and is listed as
    /// `name`. `image` is the program it runs, `read` gives its command; one
    /// that can't be read yet is asked again.
    pub fn role(
        &mut self,
        pid: Pid,
        start: u64,
        parent: Option<Pid>,
        name: &str,
        image: impl FnOnce() -> String,
        read: impl FnOnce() -> Option<Command>,
    ) -> Role {
        // The name too: a new process is a copy of its parent at first.
        if let Some((at, as_, role)) = self.roles.get(&pid)
            && *at == start
            && as_ == name
        {
            return *role;
        }
        let image = image();
        let image = image.as_str();
        let command = asks(image).then(read).flatten();
        let mut role = role(image, command.as_ref());
        // A program that renamed its process hides its arguments with it.
        role.entry = role.entry.or_else(|| crate::recognize(name, &[]));
        self.changed = true;
        self.seen.apply(Event::Exit(pid));
        if asks(image) && command.is_none() {
            self.roles.remove(&pid);
            return role;
        }
        self.roles.insert(pid, (start, name.to_owned(), role));
        if let Some(c) = command.filter(|c| crate::candidate(&c.image) || crate::candidate(image)) {
            self.seen.apply(Event::Start(Some(Observed {
                pid,
                parent,
                image: c.image,
                argv: c.argv,
                cwd: None,
                title: None,
            })));
        }
        role
    }

    /// After a whole list: forget those not in it. The agents by the process
    /// their tree begins with; these are roots also where the program is
    /// none that [`role`] knows, such as a script under `aeon run`.
    pub fn agents(&mut self, here: impl Fn(Pid) -> bool) -> &BTreeMap<Pid, String> {
        let gone: Vec<_> = self.roles.keys().copied().filter(|p| !here(*p)).collect();
        for pid in gone {
            self.roles.remove(&pid);
            self.seen.apply(Event::Exit(pid));
            self.changed = true;
        }
        if std::mem::take(&mut self.changed) {
            let found = self.seen.instances().into_iter();
            self.agents = found.map(|i| (i.pid, i.agent)).collect();
        }
        &self.agents
    }
}

/// The name for the root of a tree that no run and no flag names.
pub fn plain_name(role: Role) -> &'static str {
    match role.entry.map(Entry::agent) {
        Some(Agent::ClaudeCode) => "Claude",
        Some(Agent::Codex) => "Codex",
        Some(Agent::Grok) => "Grok",
        Some(Agent::GeminiAg) => "Gemini-AG",
        Some(Agent::GeminiCli) => "Gemini-CLI",
        _ if role.tool == Some(Tool::Benchmark) => "Aeon benchmark",
        _ => "",
    }
}

/// Mark the agents that only [`Known::agents`] knows, and name every root.
pub fn name_agents(known: &BTreeMap<Pid, String>, sample: &mut super::load::Sample) {
    for (&pid, p) in &mut sample.programs {
        let name = known.get(&pid);
        if name.is_some() && p.role.entry.is_none() {
            p.role.entry = Some(Entry::Manual(Agent::Other));
        }
        let plain = plain_name(p.role);
        if let Some(name) = name.cloned().or((!plain.is_empty()).then(|| plain.into())) {
            sample.agents.insert(pid, name);
        }
    }
}
