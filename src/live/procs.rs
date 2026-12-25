// SPDX-License-Identifier: BSD-3-Clause
//! The processes in the detail of a row, as a table: every recognised
//! agent process of a sampled tree gets a row. Helpers (an Electron app's
//! renderer and GPU processes) are labelled, never dropped; those that are
//! alike and idle are one row until Space opens it.
use super::{
    Snapshot, feed,
    jobs::Pick,
    label,
    panels::table::{Kind, Row, Table},
    panes::Resources,
};
use crate::{
    Agent, Entry, Member, Tree,
    instances::LiveRow,
    words::{age, folder_name, program},
};
use std::collections::BTreeSet;

fn argv(m: &Member) -> &[String] {
    m.command.as_ref().map_or(&[], |c| c.argv.as_slice())
}

/// The image shown: the executable's name, `aider` for a Python running
/// aider, else the recognised client's own name.
pub(super) fn image(m: &Member) -> String {
    if let Some(c) = &m.command {
        let name = program(&c.image);
        let aider = argv(m)
            .iter()
            .take_while(|a| a.as_str() != "--")
            .any(|a| a == "aider" || program(a) == "aider");
        if name.starts_with("python") && aider {
            return "aider".into();
        }
        if !name.is_empty() {
            return label(&name, 16);
        }
    }
    match m.entry {
        Some(Entry::Launcher(_)) => "node",
        Some(e) => match e.agent() {
            Agent::ClaudeCode => "claude",
            Agent::Codex => "codex",
            Agent::Grok => "grok",
            Agent::GeminiAg => "agy",
            Agent::GeminiCli => "gemini",
            Agent::Other => "?",
        },
        None => "?",
    }
    .into()
}

/// Chromium-style helper type (`--type=renderer`), if any.
fn helper(m: &Member) -> Option<&str> {
    argv(m).iter().find_map(|a| a.strip_prefix("--type="))
}

/// Whether it is a helper of a desktop app.
pub(super) fn helps(m: &Member) -> bool {
    helper(m).is_some()
}

/// The process's role: wrapper (a launcher such as node running the CLI
/// script), helper (a child process of an app), app (a desktop app's main
/// process), subagent host (hosting in-process tasks), else cli.
pub(super) fn role(m: &Member, hosted: usize) -> &'static str {
    if helper(m).is_some() {
        return "helper";
    }
    match m.entry {
        Some(Entry::Launcher(_)) => "wrapper",
        None => "helper",
        Some(_) if hosted > 0 => "subagent host",
        Some(_) => {
            if desktop(m) {
                "app"
            } else {
                "cli"
            }
        }
    }
}

/// A desktop app's own process (never a run).
pub(super) fn desktop(m: &Member) -> bool {
    m.command
        .as_ref()
        .is_some_and(|c| crate::desktop_app(&c.image, &c.argv))
}

/// Whether a tree belongs to a desktop app: its root does.
pub(super) fn app_tree(tree: &Tree, root: crate::Lifetime) -> bool {
    tree.processes.iter().any(|m| m.id == root && desktop(m))
}

/// What the app's one line is called.
pub(super) fn app_name(agent: Agent) -> &'static str {
    match agent {
        Agent::ClaudeCode => "Claude app",
        Agent::Codex => "Codex app",
        Agent::Grok => "Grok app",
        _ => "Desktop app",
    }
}

/// The members of a tree that get a row: the root, every recognised
/// process and every labelled helper. Untouched children (a shell a tool
/// ran) count only in the tree's totals.
pub(super) fn members(tree: &Tree, root: crate::Lifetime) -> impl Iterator<Item = &Member> {
    tree.processes
        .iter()
        .filter(move |m| m.id == root || m.entry.is_some() || helper(m).is_some())
}

fn basename(path: &str) -> String {
    label(folder_name(path), 32)
}

/// One process as its row of the details has it.
struct Proc {
    pid: u32,
    image: String,
    /// What it is: `cli`, `wrapper`, `helper renderer`.
    role: String,
    /// Of the whole computer, from 0 to 1.
    cpu: Option<f64>,
    rss: Option<u64>,
    threads: Option<u64>,
    /// Seconds since it began.
    age: Option<i64>,
    /// Its task with that one's state, then the folder it works in.
    place: String,
}

fn proc(s: &Snapshot, m: &Member, root: crate::Lifetime, live: Option<&LiveRow>) -> Proc {
    let pid = m.id.pid;
    let hosted = s.hosted.get(&pid).map_or(0, |t| {
        t.iter()
            .filter(|t| live.and_then(|l| l.task.as_deref()) != Some(t.as_str()))
            .count()
    });
    let role = match helper(m) {
        Some(kind) => format!("helper {}", label(kind, 16)),
        None => role(m, hosted).into(),
    };
    let cwd = m
        .command
        .as_ref()
        .and_then(|c| c.cwd.as_deref())
        .or(live.and_then(|l| l.cwd.as_deref()))
        .map(basename);
    let began = live.and_then(|l| l.start.parse::<super::Time>().ok());
    let age = began
        .map(|t| (s.now - t).num_seconds())
        .or_else(|| s.ages.get(&pid).copied());
    let task = live.and_then(|l| l.task.as_deref()).map(|task| {
        let reported = s.reported.get(task);
        let idle = s.idle.get(&root.pid).copied();
        let state = match s.frozen(pid) {
            true => super::jobs::FROZEN,
            false => feed::state_word(reported, idle),
        };
        format!("{} {state}", label(task, 24)).trim_end().to_owned()
    });
    let place: Vec<_> = task.into_iter().chain(cwd).collect();
    Proc {
        pid,
        image: image(m),
        role,
        cpu: m.host_share,
        rss: m.resident_bytes,
        threads: m.threads,
        age,
        place: match place.is_empty() {
            true => "-".into(),
            false => place.join("  "),
        },
    }
}

/// Under this share of the computer a process uses nothing: it shows as 0.0%,
/// and one that shows as 0.1% is never among the idle ones.
const IDLE: f64 = 0.0005;
/// The rows keep their order for so many seconds, so that they do not jump at
/// each reading.
const HOLDS: i64 = 5;

/// The table of the open details, and what keeps its rows in place from one
/// reading to the next.
#[derive(Default)]
pub(super) struct Shown {
    pub table: Option<Table>,
    /// The line of the details that it stands before, in the plain view.
    pub at: usize,
    /// Space opened the row of those that are alike and idle.
    pub open: bool,
    /// Whose rows these are, when they were sorted, and in which order.
    of: Option<Pick>,
    sorted: Option<super::Time>,
    order: Vec<u32>,
    /// Those that the one row stands for.
    idle: BTreeSet<u32>,
}

/// `42s`, `1m34s`, `1h05m`, and from a hundred hours on `4d04h`: never wider
/// than its column.
fn old(seconds: Option<i64>) -> String {
    match seconds {
        Some(s) if s >= 360_000 => crate::words::short(s),
        _ => age(seconds),
    }
}

fn share(cpu: Option<f64>) -> String {
    cpu.map_or("-".into(), |v| format!("{:.1}%", 100. * v))
}

/// `1 process`, `41 processes`.
pub(super) fn counted(n: usize) -> String {
    format!("{n} process{}", if n == 1 { "" } else { "es" })
}

impl Shown {
    /// Space: opens the row of the idle ones, or closes it. Where there is no
    /// such row the key does nothing, so that none stays open unseen.
    pub fn toggle(&mut self) {
        if !self.idle.is_empty() {
            self.open ^= true;
        }
    }

    /// The details closed, or show what has no processes: nothing is kept of
    /// the rows that were there, but `table`, which the caller sets.
    pub fn forget(&mut self, table: Option<Table>) {
        *self = Self {
            table,
            ..Self::default()
        };
    }

    /// The processes of these trees as a table: all of them together in its
    /// first row, then each by its CPU and its memory. With the panels the
    /// memory is worded as they word it, else as the plain table does.
    pub fn fill(&mut self, s: &Snapshot, pick: &Pick, trees: &[crate::Lifetime], sum: &Resources) {
        self.table = None;
        let Some(frame) = &s.agents else { return };
        let panels = s.board().is_some();
        let mut procs = Vec::new();
        let mut threads = None::<u64>;
        for id in trees {
            let tree = &frame.trees[id].1;
            for t in tree.processes.iter().filter_map(|m| m.threads) {
                *threads.get_or_insert(0) += t;
            }
            procs.extend(members(tree, *id).map(|m| {
                let live = s.live.iter().find(|r| r.pid == m.id.pid);
                proc(s, m, *id, live)
            }));
        }
        procs.sort_by(|a, b| {
            let cpu = |p: &Proc| p.cpu.unwrap_or(-1.);
            cpu(b)
                .total_cmp(&cpu(a))
                .then(b.rss.cmp(&a.rss))
                .then(a.pid.cmp(&b.pid))
        });
        // A print has no key that opens a row: it shows every process.
        let screen = s.size.0 > 0 && s.size.1 > 0;
        if self.of.as_ref() != Some(pick) {
            self.open = false;
        }
        let rests = |p: &Proc| p.cpu.is_some_and(|share| share < IDLE);
        let kept = self.of.as_ref() == Some(pick)
            && self
                .sorted
                .is_some_and(|at| (0..HOLDS).contains(&(s.now - at).num_seconds()));
        if kept && screen {
            // What came since stands behind the others until they are sorted
            // again, and what works again is a row of its own at once.
            self.order.retain(|pid| procs.iter().any(|p| p.pid == *pid));
            let new = procs.iter().filter(|p| !self.order.contains(&p.pid));
            let new: Vec<_> = new.map(|p| p.pid).collect();
            self.order.extend(new);
            self.idle
                .retain(|pid| procs.iter().any(|p| p.pid == *pid && rests(p)));
        } else {
            self.of = Some(pick.clone());
            self.sorted = Some(s.now);
            self.order = procs.iter().map(|p| p.pid).collect();
            let alike = |p: &Proc| {
                let same = |o: &&Proc| o.image == p.image && o.role == p.role;
                procs.iter().filter(same).count() > 1
            };
            let idle = procs.iter().filter(|p| screen && rests(p) && alike(p));
            self.idle = idle.map(|p| p.pid).collect();
        }
        if self.idle.len() < 2 {
            self.idle.clear();
        }
        let memory = |bytes: u128, all: bool| {
            let text = match panels {
                true => crate::words::gigabytes(bytes as f64),
                false => format!("{}MiB", bytes >> 20),
            };
            format!("{text}{}", if all { "" } else { "*" })
        };
        let dash = || String::from("-");
        let count = |n: Option<u64>| n.map_or(dash(), |n| n.to_string());
        let mut rows = vec![Row {
            kind: Kind::Sum,
            cells: [
                counted(sum.members),
                String::new(),
                sum.cells()[0].clone(),
                sum.memory()
                    .map_or(dash(), |(bytes, all)| memory(bytes, all)),
                count(threads),
                String::new(),
                String::new(),
                String::new(),
            ],
        }];
        let folded = |p: &Proc| !self.open && self.idle.contains(&p.pid);
        let by_pid = |pid: &u32| procs.iter().find(|p| p.pid == *pid);
        for p in self.order.iter().filter_map(by_pid).filter(|p| !folded(p)) {
            rows.push(Row {
                kind: Kind::Process,
                cells: [
                    p.image.clone(),
                    p.role.clone(),
                    share(p.cpu),
                    p.rss.map_or(dash(), |b| memory(b.into(), true)),
                    count(p.threads),
                    old(p.age),
                    p.pid.to_string(),
                    p.place.clone(),
                ],
            });
        }
        let rest: Vec<_> = procs.iter().filter(|p| folded(p)).collect();
        if !rest.is_empty() {
            let kinds = rest.iter().map(|p| format!("{} {}", p.image, p.role));
            let kinds: BTreeSet<_> = kinds.collect();
            let kinds: Vec<_> = kinds.into_iter().collect();
            let sum = |of: &dyn Fn(&Proc) -> Option<u64>| -> u64 {
                rest.iter().filter_map(|p| of(p)).sum()
            };
            rows.push(Row {
                kind: Kind::Idle,
                cells: [
                    format!("{} more, idle", rest.len()),
                    "Space opens".into(),
                    share(Some(rest.iter().filter_map(|p| p.cpu).sum())),
                    memory(u128::from(sum(&|p| p.rss)), true),
                    count(Some(sum(&|p| p.threads))),
                    String::new(),
                    String::new(),
                    kinds.join(", "),
                ],
            });
        }
        let heads = match panels {
            true => [
                "Process",
                "What it is",
                "CPU",
                "Memory",
                "Threads",
                "Age",
                "PID",
                "Task, folder",
            ],
            false => [
                "PROCESS",
                "WHAT IT IS",
                "CPU",
                "RSS",
                "THREADS",
                "AGE",
                "PID",
                "TASK, FOLDER",
            ],
        };
        self.table = Some(Table { heads, rows });
    }
}

#[cfg(test)]
#[path = "crowd_tests.rs"]
mod crowd;

#[cfg(test)]
#[path = "procs_tests.rs"]
mod shown;

#[cfg(test)]
mod tests {
    use super::*;

    fn member(image: &str, argv: &[&str], entry: Option<Entry>) -> Member {
        Member {
            entry,
            command: Some(crate::Command {
                image: image.into(),
                argv: argv.iter().map(|s| s.to_string()).collect(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn roles_and_images_from_the_command() {
        let native = Some(Entry::Native(Agent::ClaudeCode));
        let cli = member("C:/Users/u/.local/bin/claude.exe", &[], native);
        assert_eq!((image(&cli).as_str(), role(&cli, 0)), ("claude", "cli"));
        assert_eq!(role(&cli, 2), "subagent host");
        let app = member(
            "C:\\Users\\u\\AppData\\Local\\AnthropicClaude\\app-1\\Claude.exe",
            &[],
            native,
        );
        assert_eq!(role(&app, 0), "app");
        let gpu = member(
            "C:\\Users\\u\\AppData\\Local\\AnthropicClaude\\app-1\\Claude.exe",
            &["--type=gpu-process"],
            native,
        );
        assert_eq!(role(&gpu, 0), "helper");
        let node = member(
            "/usr/bin/node",
            &["/x/@openai/codex/bin/codex.js"],
            Some(Entry::Launcher(Agent::Codex)),
        );
        assert_eq!((image(&node).as_str(), role(&node, 0)), ("node", "wrapper"));
        let aider = member(
            "/usr/bin/python3",
            &["-m", "aider", "--model", "x"],
            Some(Entry::Manual(Agent::Other)),
        );
        assert_eq!(image(&aider), "aider");
        let bare = Member {
            entry: Some(Entry::Native(Agent::Grok)),
            ..Default::default()
        };
        assert_eq!(image(&bare), "grok");
        assert_eq!(basename("C:\\w\\wt-claude-T1505\\"), "wt-claude-T1505");
    }
}
