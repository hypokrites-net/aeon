// SPDX-License-Identifier: BSD-3-Clause
//! Process lines (T1505), shown in the detail of a row: every recognised
//! agent process of a sampled tree gets one. Helpers (an Electron app's
//! renderer and GPU processes) are labelled, never dropped.
use super::{Snapshot, age, feed, label};
use crate::{Agent, Entry, Member, Tree, instances::LiveRow};

fn stem(path: &str) -> String {
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let lower = file.to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_owned()
}

fn argv(m: &Member) -> &[String] {
    m.command.as_ref().map_or(&[], |c| c.argv.as_slice())
}

/// The image shown: the executable's name, `aider` for a Python running
/// aider, else the recognised client's own name.
pub(super) fn image(m: &Member) -> String {
    if let Some(c) = &m.command {
        let name = stem(&c.image);
        let aider = argv(m)
            .iter()
            .take_while(|a| a.as_str() != "--")
            .any(|a| a == "aider" || stem(a) == "aider");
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
    let trimmed = path.trim_end_matches(['/', '\\']);
    label(trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed), 32)
}

/// One process row: `pid N  image  role  cwd  cpu  rss  thr  load  age`,
/// then the task and its state when one is known.
pub(super) fn line(
    s: &Snapshot,
    m: &Member,
    root: crate::Lifetime,
    live: Option<&LiveRow>,
) -> String {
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
        .map_or("-".into(), basename);
    let cpu = m
        .host_share
        .map_or("-".into(), |v| format!("{:.1}%", 100. * v));
    let rss = m
        .resident_bytes
        .map_or("-".into(), |b| format!("{}MiB", b >> 20));
    let threads = m.threads.map_or("-".into(), |t| t.to_string());
    let load = super::load::show((m.id == root).then(|| s.load.get(&pid).copied()).flatten());
    let began = live.and_then(|l| l.start.parse::<super::Time>().ok());
    let seconds = began
        .map(|t| (s.now - t).num_seconds())
        .or_else(|| s.ages.get(&pid).copied());
    let mut out = format!(
        "    pid {pid}  {}  {role}  {cwd}  cpu {cpu}  rss {rss}  thr {threads}  {load}  age {}",
        image(m),
        age(seconds)
    );
    if let Some(task) = live.and_then(|l| l.task.as_deref()) {
        let reported = s.reported.get(task);
        let idle = s.idle.get(&root.pid).copied();
        out.push_str(&format!("  {}", label(task, 24)));
        let state = feed::state_word(reported, idle);
        if !state.is_empty() {
            out.push_str(&format!("  {state}"));
        }
    }
    out
}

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
