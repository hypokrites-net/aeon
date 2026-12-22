// SPDX-License-Identifier: BSD-3-Clause
//! T1521: what Aeon finds on its own. Installed agent CLIs (a data table,
//! not code per CLI), their versions and read-only provider probes turned
//! into readings, and admission of dispatch requests. Everything here only
//! reads: no prompt is sent, no key or token is read, printed or stored.
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// One CLI Aeon knows: the agent it serves, the executable names to look
/// for, and the read-only commands it offers.
#[derive(Clone, Copy, Debug)]
pub struct Cli {
    pub name: &'static str,
    pub agent: &'static str,
    pub provider: &'static str,
    pub executables: &'static [&'static str],
    pub version: &'static [&'static str],
    /// The CLI's own read-only status/usage command, if it has one.
    pub probe: Option<Probe>,
}

/// A parser for one window of a probe's output: (used %, reset RFC 3339).
pub type Parse = fn(&str, &str) -> Result<(f64, String), &'static str>;

/// A read-only usage command (no prompt sent, no tokens spent) and how its
/// output turns into readings.
#[derive(Clone, Copy, Debug)]
pub struct Probe {
    pub args: &'static [&'static str],
    /// The windows `parse` is asked for.
    pub windows: &'static [&'static str],
    /// The CLI's own format; None reads lines with `parse_probe`.
    pub parse: Option<Parse>,
}

/// Only commands known to answer without a prompt: `grok usage --json`
/// (the headless plan query) and `agy usage` (the headless /stats table),
/// the same commands the agent entities probe.
const GROK_USAGE: Probe = Probe {
    args: &["usage", "--json"],
    windows: &["weekly"],
    parse: Some(crate::agents::grok_usage),
};
const AGY_USAGE: Probe = Probe {
    args: &["usage"],
    windows: &["weekly", "5h"],
    parse: Some(crate::agents::agy_usage),
};
const OLLAMA_LIST: Probe = Probe {
    args: &["list"],
    windows: &[],
    parse: None,
};

/// The readings a probe's output carries.
pub fn probe_readings(p: &Probe, out: &str) -> Vec<Reading> {
    match p.parse {
        None => parse_probe(out),
        Some(f) => p
            .windows
            .iter()
            .filter_map(|w| {
                f(out, w).ok().map(|(used_pct, resets_at)| Reading {
                    window: w,
                    used_pct,
                    resets_at,
                })
            })
            .collect(),
    }
}

/// The table every scan is driven by.
pub const CLIS: &[Cli] = &[
    cli("claude", "Claude", "anthropic", &["claude"], None),
    cli("codex", "Codex", "openai", &["codex"], None),
    cli("grok", "Grok", "xai", &["grok"], Some(GROK_USAGE)),
    cli("agy", "Gemini", "google", &["agy"], Some(AGY_USAGE)),
    cli("gemini", "Gemini", "google", &["gemini"], None),
    cli("aider", "Aider", "any", &["aider"], None),
    cli("cursor-agent", "Cursor", "cursor", &["cursor-agent"], None),
    cli("opencode", "OpenCode", "any", &["opencode"], None),
    cli("ollama", "Ollama", "local", &["ollama"], Some(OLLAMA_LIST)),
    cli(
        "llama-server",
        "llama.cpp",
        "local",
        &["llama-server"],
        None,
    ),
    cli("vllm", "vLLM", "local", &["vllm"], None),
];

const fn cli(
    name: &'static str,
    agent: &'static str,
    provider: &'static str,
    executables: &'static [&'static str],
    probe: Option<Probe>,
) -> Cli {
    Cli {
        name,
        agent,
        provider,
        executables,
        version: &["--version"],
        probe,
    }
}

/// Executable suffixes tried per name.
fn suffixes() -> &'static [&'static str] {
    if cfg!(windows) {
        &[".exe", ".cmd", ".bat", ""]
    } else {
        &[""]
    }
}

/// Where to look: PATH, then the known install places under `home`.
pub fn search_dirs(path: Option<OsString>, home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = path
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(h) = home {
        for rel in [
            ".local/bin",
            ".cargo/bin",
            ".npm-global/bin",
            "AppData/Roaming/npm",
            "AppData/Local/pnpm",
            "AppData/Local/Microsoft/WindowsApps",
            ".local/pipx/venvs",
            "Library/pnpm",
        ] {
            dirs.push(h.join(rel));
        }
    }
    if cfg!(windows) {
        for var in ["ProgramFiles", "LOCALAPPDATA"] {
            if let Some(p) = std::env::var_os(var) {
                dirs.push(PathBuf::from(p).join("Programs"));
            }
        }
    } else {
        dirs.push(PathBuf::from("/usr/local/bin"));
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
    }
    let mut seen = std::collections::BTreeSet::new();
    dirs.retain(|d| seen.insert(d.clone()));
    dirs
}

/// A CLI found on disk.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub cli: &'static str,
    pub path: PathBuf,
}

/// The first match per CLI in `dirs`, in directory order.
pub fn scan(table: &[Cli], dirs: &[PathBuf]) -> Vec<Found> {
    let mut out = Vec::new();
    for c in table {
        'dirs: for d in dirs {
            for exe in c.executables {
                for sfx in suffixes() {
                    let p = d.join(format!("{exe}{sfx}"));
                    if p.is_file() {
                        out.push(Found {
                            cli: c.name,
                            path: p,
                        });
                        break 'dirs;
                    }
                }
            }
        }
    }
    out
}

/// The first version-looking token (digits and dots, at least one dot).
pub fn parse_version(output: &str) -> Option<String> {
    output
        .split(|c: char| c.is_whitespace() || c == ',' || c == '(' || c == ')')
        .map(|t| t.trim_start_matches('v'))
        .find(|t| {
            t.contains('.')
                && t.split('.')
                    .next()
                    .is_some_and(|h| !h.is_empty() && h.chars().all(|c| c.is_ascii_digit()))
        })
        .map(|t| t.trim_end_matches('.').to_owned())
}

/// One quota reading a probe reported.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub window: &'static str,
    pub used_pct: f64,
    pub resets_at: String,
}

/// Quota readings from a probe's output: a line naming a window (5h,
/// weekly, monthly), a percentage used and an RFC3339 reset time. Lines
/// that do not carry all three are not readings.
pub fn parse_probe(output: &str) -> Vec<Reading> {
    let mut out = Vec::new();
    for line in output.lines() {
        let lower = line.to_ascii_lowercase();
        let window = if lower.contains("5h") || lower.contains("5-hour") {
            "5h"
        } else if lower.contains("week") {
            "weekly"
        } else if lower.contains("month") {
            "monthly"
        } else {
            continue;
        };
        let words: Vec<&str> = line
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .collect();
        let used = words.iter().find_map(|w| {
            w.strip_suffix('%')
                .and_then(|n| n.parse::<f64>().ok())
                .filter(|n| n.is_finite() && (0. ..=100.).contains(n))
        });
        let reset = words
            .iter()
            .find_map(|w| chrono::DateTime::parse_from_rfc3339(w).ok());
        if let (Some(used_pct), Some(r)) = (used, reset) {
            out.push(Reading {
                window,
                used_pct,
                resets_at: r
                    .to_utc()
                    .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true),
            });
        }
    }
    out
}

/// The ledger probe event for a reading, as `aeon record probe` writes it.
pub fn reading_event(agent: &str, r: &Reading, at: &str) -> Map<String, Value> {
    let mut e = Map::new();
    e.insert("event".into(), json!("probe"));
    e.insert("agent".into(), json!(agent));
    e.insert("source".into(), json!("scan"));
    e.insert("ts".into(), json!(at));
    e.insert("window".into(), json!(r.window));
    e.insert("used_pct".into(), json!(r.used_pct));
    e.insert("resets_at".into(), json!(r.resets_at));
    e.insert("observed_at".into(), json!(at));
    e
}

/// The ledger probe event for a probe that gave no reading (refused,
/// timed out or not parseable): a failed reading with its reason.
pub fn failed_event(agent: &str, reason: &str, at: &str) -> Map<String, Value> {
    let mut e = Map::new();
    e.insert("event".into(), json!("probe"));
    e.insert("agent".into(), json!(agent));
    e.insert("source".into(), json!("scan"));
    e.insert("ts".into(), json!(at));
    e.insert("window".into(), json!("weekly"));
    e.insert("failed".into(), json!(reason));
    e.insert("observed_at".into(), json!(at));
    e
}

/// What the scan knows of one installed CLI, kept in `installed.json`.
#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub cli: String,
    pub path: String,
    pub version: Option<String>,
    pub provider: String,
    pub probe: String,
    pub first_seen: String,
    pub last_seen: String,
}

impl Installed {
    fn to_json(&self) -> Value {
        json!({"cli": self.cli, "path": self.path, "version": self.version,
               "provider": self.provider, "probe": self.probe,
               "first_seen": self.first_seen, "last_seen": self.last_seen})
    }
    fn from_json(v: &Value) -> Option<Self> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        Some(Self {
            cli: s("cli")?,
            path: s("path")?,
            version: s("version"),
            provider: s("provider").unwrap_or_default(),
            probe: s("probe").unwrap_or_default(),
            first_seen: s("first_seen")?,
            last_seen: s("last_seen")?,
        })
    }
    /// The table's line.
    pub fn line(&self) -> String {
        format!(
            "{:<13} {:<10} {:<10} {:<28} {}",
            self.cli,
            self.version.as_deref().unwrap_or("?"),
            self.provider,
            self.probe,
            self.path
        )
    }
}

pub fn installed_file(root: &Path) -> PathBuf {
    crate::store::config_dir(root).join("installed.json")
}

/// What the last scan found, for `aeon --installed`: a table, or the stored
/// rows as JSON. Starts nothing; `aeon scan` refreshes it.
pub fn installed(root: &Path, json: bool) -> std::io::Result<String> {
    let path = installed_file(root);
    let bytes = match std::fs::read(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(std::io::Error::new(
                e.kind(),
                "no scan is stored yet: run `aeon scan`",
            ));
        }
        r => r.map_err(|e| crate::store::at(&path, e))?,
    };
    let rows = serde_json::from_slice::<Value>(&bytes).ok();
    let rows = rows.as_ref().and_then(Value::as_array).ok_or_else(|| {
        let e = std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "not a list of scanned CLIs",
        );
        crate::store::at(&path, e)
    })?;
    let rows: Vec<_> = rows.iter().filter_map(Installed::from_json).collect();
    if json {
        let rows = rows.iter().map(Installed::to_json).collect();
        return Ok(crate::canonical::text(&Value::Array(rows)));
    }
    let head = Installed {
        cli: "NAME".into(),
        version: Some("VERSION".into()),
        provider: "PROVIDER".into(),
        probe: "PROBE".into(),
        path: "PATH".into(),
        first_seen: String::new(),
        last_seen: String::new(),
    };
    let lines: Vec<_> = std::iter::once(&head)
        .chain(&rows)
        .map(Installed::line)
        .collect();
    Ok(lines.join("\n"))
}

pub fn load(root: &Path) -> Vec<Installed> {
    std::fs::read(installed_file(root))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.as_array().cloned())
        .map(|a| a.iter().filter_map(Installed::from_json).collect())
        .unwrap_or_default()
}

/// Merge a scan into what was known: first_seen kept, last_seen moved.
/// CLIs not seen this time stay with their old last_seen.
pub fn merge(old: Vec<Installed>, new: Vec<Installed>) -> Vec<Installed> {
    let mut by: BTreeMap<String, Installed> = old.into_iter().map(|i| (i.cli.clone(), i)).collect();
    for mut n in new {
        if let Some(o) = by.get(&n.cli) {
            n.first_seen = o.first_seen.clone();
        }
        by.insert(n.cli.clone(), n);
    }
    by.into_values().collect()
}

pub fn save(root: &Path, list: &[Installed]) -> io::Result<()> {
    let v = Value::Array(list.iter().map(Installed::to_json).collect());
    let text = crate::canonical::to_string(&v).map_err(io::Error::other)?;
    std::fs::create_dir_all(crate::store::config_dir(root))?;
    std::fs::write(installed_file(root), text)
}

/// How long a CLI may take to say its version.
const VERSION_LIMIT: Duration = Duration::from_secs(5);
/// How long a usage command may take: `grok usage` starts a background
/// service first, which takes more than 5 s on a busy machine.
pub(crate) const PROBE_LIMIT: Duration = Duration::from_secs(20);

/// Runs a read-only command and returns its stdout, or None when it fails to
/// start or takes longer than `limit`.
pub trait Runner {
    fn output(&mut self, program: &Path, args: &[&str], limit: Duration) -> Option<String>;
}

/// The real runner: no window, no stdin.
pub struct System;

impl Runner for System {
    fn output(&mut self, program: &Path, args: &[&str], limit: Duration) -> Option<String> {
        use std::io::Read;
        use std::process::{Command, Stdio};
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().ok()?;
        let mut stdout = child.stdout.take()?;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = stdout.read_to_string(&mut s);
            let _ = tx.send(s);
        });
        let start = std::time::Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if start.elapsed() < limit => {
                    std::thread::sleep(Duration::from_millis(25))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
        // A service the command left running may hold its output open.
        rx.recv_timeout(limit.saturating_sub(start.elapsed())).ok()
    }
}

/// One scan: find, version, probe. Returns the installed list for this
/// scan and the probe events to record.
pub fn survey(
    table: &[Cli],
    dirs: &[PathBuf],
    runner: &mut dyn Runner,
    at: &str,
) -> (Vec<Installed>, Vec<Map<String, Value>>) {
    let mut list = Vec::new();
    let mut events = Vec::new();
    for f in scan(table, dirs) {
        let Some(c) = table.iter().find(|c| c.name == f.cli) else {
            continue;
        };
        let version = runner
            .output(&f.path, c.version, VERSION_LIMIT)
            .and_then(|o| parse_version(&o));
        let probe = match c.probe {
            None => "installed, no probe".to_owned(),
            Some(p) => match runner.output(&f.path, p.args, PROBE_LIMIT) {
                None => {
                    events.push(failed_event(c.agent, "no answer", at));
                    "probe failed".to_owned()
                }
                Some(out) => {
                    let rs = probe_readings(&p, &out);
                    let n = rs.len();
                    if n == 0 {
                        events.push(failed_event(c.agent, "no reading in the answer", at));
                    }
                    events.extend(rs.iter().map(|r| reading_event(c.agent, r, at)));
                    format!("probed {at} ({n} readings)")
                }
            },
        };
        list.push(Installed {
            cli: c.name.into(),
            path: f.path.display().to_string(),
            version,
            provider: c.provider.into(),
            probe,
            first_seen: at.into(),
            last_seen: at.into(),
        });
    }
    (list, events)
}

/// `aeon scan [--root DIR]`: survey, merge into installed.json, record
/// readings; returns the view's lines.
pub fn run_scan(root: &Path) -> io::Result<Vec<String>> {
    let at = chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now())
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let home =
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    let dirs = search_dirs(std::env::var_os("PATH"), home.as_deref());
    let (list, events) = survey(CLIS, &dirs, &mut System, &at);
    for e in events {
        crate::store::record::append(root, e)?;
    }
    let merged = merge(load(root), list);
    save(root, &merged)?;
    Ok(merged.iter().map(Installed::line).collect())
}

/// A dispatch request over liminal-net (`aeon-dispatch`).
#[derive(Clone, Debug, PartialEq)]
pub struct DispatchRequest {
    pub task: String,
    pub cli: String,
    pub args: Vec<String>,
    pub sender_pid: u32,
    pub sender_user: String,
    /// The task's brief, a path relative to the project folder.
    pub brief: String,
    /// The branch the task starts from.
    pub base: String,
}

/// What the node can see of the project folder: whether a brief (a path
/// already checked to stay inside the tree) is a file there, and whether a
/// branch exists.
pub struct Tree<'a> {
    pub brief: &'a dyn Fn(&str) -> bool,
    pub base: &'a dyn Fn(&str) -> bool,
}

/// Whether `brief` is a relative path that stays inside the tree: no root,
/// prefix or drive, no `..`, forward or back slashes alike.
pub fn brief_inside(brief: &str) -> bool {
    !brief.is_empty()
        && !brief.starts_with(['/', '\\'])
        && !brief.contains(':')
        && brief.split(['/', '\\']).all(|c| !c.is_empty() && c != "..")
}

/// Whether `base` is a plain branch name (no option, no range, no ref
/// syntax git would read as something else).
pub fn base_plain(base: &str) -> bool {
    !base.is_empty()
        && !base.starts_with(['-', '/'])
        && !base.ends_with(['/', '.'])
        && !base.contains("..")
        && !base.contains("@{")
        && !base.ends_with(".lock")
        && base
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./+".contains(c))
}

/// Same rules as signals: same user, not from inside a run's tree; the CLI
/// must be one the scan found; the brief must be a file inside the
/// project folder and the base an existing branch. Every decision is audited.
pub fn admit_dispatch(
    req: &DispatchRequest,
    me: &str,
    inside: impl Fn(u32) -> bool,
    installed: &[Installed],
    tree: &Tree<'_>,
    audit: &mut dyn FnMut(&DispatchRequest, &Result<(), String>),
) -> Result<(), String> {
    let decision = if req.sender_user != me {
        Err("refused: another user".to_owned())
    } else if inside(req.sender_pid) {
        Err("refused: sender inside the run's tree".to_owned())
    } else if !req.task.contains("::") {
        Err("refused: task is not TASK::PROJECT".to_owned())
    } else if !installed.iter().any(|i| i.cli == req.cli) {
        Err(format!("refused: {} is not an installed CLI", req.cli))
    } else if !brief_inside(&req.brief) {
        Err("refused: brief outside the project folder".to_owned())
    } else if !(tree.brief)(&req.brief) {
        Err("refused: brief missing".to_owned())
    } else if !base_plain(&req.base) {
        Err("refused: base is not a branch name".to_owned())
    } else if !(tree.base)(&req.base) {
        Err("refused: base branch missing".to_owned())
    } else {
        Ok(())
    };
    audit(req, &decision);
    decision
}

/// The audit line for a dispatch decision (no arguments are logged beyond
/// the CLI and task).
pub fn audit_line(req: &DispatchRequest, decision: &Result<(), String>, at: &str) -> String {
    let v = json!({"at": at, "kind": "aeon-dispatch", "task": req.task, "cli": req.cli,
        "brief": req.brief, "base": req.base,
        "sender_pid": req.sender_pid, "sender_user": req.sender_user,
        "decision": match decision { Ok(()) => "admitted".to_owned(), Err(e) => e.clone() }});
    crate::canonical::to_string(&v).unwrap_or_default()
}

/// Whether `pid` descends from one of `roots` (a run's tree), walking
/// parents at most 64 steps (a cycle or a reused pid ends the walk).
pub fn descends(pid: u32, parent: impl Fn(u32) -> Option<u32>, roots: &[u32]) -> bool {
    let mut at = pid;
    for _ in 0..64 {
        if roots.contains(&at) {
            return true;
        }
        match parent(at) {
            Some(p) if p != at && p != 0 => at = p,
            _ => return false,
        }
    }
    false
}

/// How often the live view scans on its own.
pub const EVERY: Duration = Duration::from_secs(10 * 60);

/// The live view's scan schedule: on start, every `EVERY`, and on demand;
/// one scan at a time, off the view's thread.
pub struct Scanner {
    root: PathBuf,
    last: Option<std::time::Instant>,
    busy: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Scanner {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            last: None,
            busy: Default::default(),
        }
    }

    /// Whether a scan should start now.
    pub fn due(&self, now: std::time::Instant, forced: bool) -> bool {
        !self.busy.load(std::sync::atomic::Ordering::SeqCst)
            && (forced || self.last.is_none_or(|l| now.duration_since(l) >= EVERY))
    }

    /// Starts a scan on a thread of its own when one is due.
    pub fn poll(&mut self, now: std::time::Instant, forced: bool) -> bool {
        let root = self.root.clone();
        self.start(now, forced, move || {
            let _ = run_scan(&root);
        })
    }

    fn start(
        &mut self,
        now: std::time::Instant,
        forced: bool,
        work: impl FnOnce() + Send + 'static,
    ) -> bool {
        if !self.due(now, forced) {
            return false;
        }
        self.last = Some(now);
        let busy = self.busy.clone();
        busy.store(true, std::sync::atomic::Ordering::SeqCst);
        let started = std::thread::Builder::new()
            .name("aeon-scan".into())
            .spawn(move || {
                work();
                busy.store(false, std::sync::atomic::Ordering::SeqCst);
            });
        if started.is_err() {
            self.busy.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        started.is_ok()
    }
}

pub mod dispatch;

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(PathBuf);
    impl Tmp {
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn tree() -> Tmp {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let d = std::env::temp_dir().join(format!("aeon-discover-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Tmp(d)
    }

    fn touch(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"").unwrap();
    }

    fn exe(name: &str) -> String {
        if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_owned()
        }
    }

    struct Canned(BTreeMap<String, String>);
    impl Runner for Canned {
        fn output(&mut self, program: &Path, args: &[&str], _: Duration) -> Option<String> {
            let stem = program.file_stem()?.to_str()?.to_owned();
            self.0.get(&format!("{stem} {}", args.join(" "))).cloned()
        }
    }

    #[test]
    fn a_fixture_tree_finds_the_clis() {
        let t = tree();
        let a = t.path().join("a");
        let b = t.path().join("b");
        touch(&b.join(exe("claude")));
        touch(&a.join(exe("codex")));
        touch(&b.join(exe("codex")));
        touch(&a.join(exe("agy")));
        touch(&a.join("unrelated"));
        std::fs::create_dir_all(a.join(exe("grok"))).unwrap(); // a dir, not a file
        let found = scan(CLIS, &[a.clone(), b.clone()]);
        let names: Vec<_> = found.iter().map(|f| f.cli).collect();
        assert_eq!(names, ["claude", "codex", "agy"]);
        assert_eq!(found[1].path, a.join(exe("codex")));
    }

    #[test]
    fn search_dirs_have_path_then_home_places() {
        let p = std::env::join_paths(["/x", "/y", "/x"]).unwrap();
        let d = search_dirs(Some(p), Some(Path::new("/h")));
        assert_eq!(d[0], PathBuf::from("/x"));
        assert_eq!(d[1], PathBuf::from("/y"));
        assert_eq!(d.iter().filter(|x| **x == Path::new("/x")).count(), 1);
        assert!(d.contains(&Path::new("/h").join(".cargo/bin")));
    }

    #[test]
    fn versions_are_parsed() {
        assert_eq!(
            parse_version("2.1.3 (Claude Code)").as_deref(),
            Some("2.1.3")
        );
        assert_eq!(
            parse_version("codex-cli v0.98.0\n").as_deref(),
            Some("0.98.0")
        );
        assert_eq!(
            parse_version("ollama version is 0.13.1").as_deref(),
            Some("0.13.1")
        );
        assert_eq!(parse_version("no version here."), None);
    }

    #[test]
    fn probes_turn_into_readings() {
        let out = "plan: pro\n5h window: 42% used, resets 2026-12-22T03:00:00Z\n\
                   weekly: 87.5% used; resets 2026-12-28T00:00:00+00:00\nmonthly: unknown\n";
        let rs = parse_probe(out);
        assert_eq!(
            rs,
            [
                Reading {
                    window: "5h",
                    used_pct: 42.,
                    resets_at: "2026-12-22T03:00:00Z".into()
                },
                Reading {
                    window: "weekly",
                    used_pct: 87.5,
                    resets_at: "2026-12-28T00:00:00Z".into()
                },
            ]
        );
        let e = reading_event("Codex", &rs[1], "2026-12-21T10:00:00Z");
        let mut check = crate::ledger::Replay::default();
        assert!(check.accept(e.clone()).is_some(), "replay refuses {e:?}");
    }

    #[test]
    fn survey_versions_probes_and_records() {
        const T: &[Cli] = &[
            Cli {
                name: "codex",
                agent: "Codex",
                provider: "openai",
                executables: &["codex"],
                version: &["--version"],
                probe: Some(Probe {
                    args: &["usage"],
                    windows: &[],
                    parse: None,
                }),
            },
            Cli {
                name: "claude",
                agent: "Claude",
                provider: "anthropic",
                executables: &["claude"],
                version: &["--version"],
                probe: None,
            },
        ];
        let t = tree();
        touch(&t.path().join(exe("codex")));
        touch(&t.path().join(exe("claude")));
        let mut r = Canned(BTreeMap::from([
            ("codex --version".into(), "codex-cli 0.98.0".into()),
            (
                "codex usage".into(),
                "weekly 30% resets 2026-12-28T00:00:00Z".into(),
            ),
            ("claude --version".into(), "2.1.3 (Claude Code)".into()),
        ]));
        let at = "2026-12-21T10:00:00Z";
        let (list, events) = survey(T, &[t.path().to_owned()], &mut r, at);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].version.as_deref(), Some("0.98.0"));
        assert!(list[0].probe.contains("1 readings"));
        assert_eq!(list[1].probe, "installed, no probe");
        assert_eq!(events.len(), 1);
        let root = tree();
        for e in events {
            crate::store::record::append(root.path(), e).unwrap();
        }
        let now = chrono::DateTime::parse_from_rfc3339(at).unwrap().to_utc();
        let usage = crate::store::readings(root.path(), now);
        assert!(usage.contains_key("Codex"), "{:?}", usage.keys());
    }

    #[test]
    fn the_installed_table_is_the_last_scans() {
        let home = tree();
        let e = installed(home.path(), false).unwrap_err().to_string();
        assert!(e.contains("no scan is stored yet") && e.contains("`aeon scan`"));
        let row = |cli: &str, version: Option<&str>| Installed {
            cli: cli.into(),
            path: format!("/bin/{cli}"),
            version: version.map(Into::into),
            provider: "openai".into(),
            probe: "installed, no probe".into(),
            first_seen: "2026-12-20T00:00:00Z".into(),
            last_seen: "2026-12-21T00:00:00Z".into(),
        };
        let rows = [row("codex", Some("0.98.0")), row("other", None)];
        let path = installed_file(home.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let stored = Value::Array(rows.iter().map(Installed::to_json).collect());
        std::fs::write(&path, stored.to_string()).unwrap();
        let table = installed(home.path(), false).unwrap();
        let words: Vec<Vec<_>> = table
            .lines()
            .map(|l| l.split_whitespace().collect())
            .collect();
        assert_eq!(words[0], ["NAME", "VERSION", "PROVIDER", "PROBE", "PATH"]);
        let probe = ["installed,", "no", "probe"];
        let line = |cli, version, path| [&[cli, version, "openai"], &probe[..], &[path]].concat();
        assert_eq!(words[1], line("codex", "0.98.0", "/bin/codex"));
        assert_eq!(words[2], line("other", "?", "/bin/other"));
        assert_eq!(words.len(), 3);
        let json: Value = serde_json::from_str(&installed(home.path(), true).unwrap()).unwrap();
        assert_eq!(json, stored);
        std::fs::write(&path, "{\"a\":").unwrap();
        let e = installed(home.path(), true).unwrap_err().to_string();
        assert!(e.contains("installed.json"), "{e}");
    }

    #[test]
    fn refused_probe_is_recorded_and_the_last_reading_stays_marked() {
        const T: &[Cli] = &[Cli {
            name: "grok",
            agent: "Grok",
            provider: "xai",
            executables: &["grok"],
            version: &["--version"],
            probe: Some(GROK_USAGE),
        }];
        let t = tree();
        touch(&t.path().join(exe("grok")));
        let mut r = Canned(BTreeMap::from([
            ("grok --version".into(), "grok 1.0.112".into()),
            (
                "grok usage --json".into(),
                "`grok usage` can't show your plan's usage here yet. Run /usage inside grok instead."
                    .into(),
            ),
        ]));
        let root = tree();
        let old = Reading {
            window: "weekly",
            used_pct: 12.,
            resets_at: "2026-12-24T00:00:00Z".into(),
        };
        crate::store::record::append(
            root.path(),
            reading_event("Grok", &old, "2026-12-17T10:00:00Z"),
        )
        .unwrap();
        let at = "2026-12-21T10:00:00Z";
        let (_, events) = survey(T, &[t.path().to_owned()], &mut r, at);
        assert_eq!(events.len(), 1);
        assert!(events[0]["failed"].is_string() && !events[0].contains_key("used_pct"));
        for e in events {
            crate::store::record::append(root.path(), e).unwrap();
        }
        let now = chrono::DateTime::parse_from_rfc3339(at).unwrap().to_utc();
        let usage = crate::store::readings(root.path(), now);
        let grok = &usage["Grok"];
        assert_eq!((grok.balance(), grok.pace), ("88%".into(), "behind"));
        let note = grok.note(now);
        assert_eq!(note.as_deref(), Some("read 4d ago, probe failed"));
    }

    #[test]
    fn merge_keeps_first_seen_and_saves() {
        let i = |v: &str, f: &str| Installed {
            cli: "codex".into(),
            path: "p".into(),
            version: Some(v.into()),
            provider: "openai".into(),
            probe: String::new(),
            first_seen: f.into(),
            last_seen: f.into(),
        };
        let m = merge(
            vec![i("1.0", "2026-12-01T00:00:00Z")],
            vec![i("2.0", "2026-12-21T00:00:00Z")],
        );
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].first_seen, "2026-12-01T00:00:00Z");
        assert_eq!(m[0].last_seen, "2026-12-21T00:00:00Z");
        assert_eq!(m[0].version.as_deref(), Some("2.0"));
        let root = tree();
        save(root.path(), &m).unwrap();
        assert_eq!(load(root.path()), m);
    }

    #[test]
    fn dispatch_requests_are_admitted_and_refused() {
        let installed = vec![Installed {
            cli: "codex".into(),
            path: "p".into(),
            version: None,
            provider: String::new(),
            probe: String::new(),
            first_seen: String::new(),
            last_seen: String::new(),
        }];
        let ok = DispatchRequest {
            task: "T1::Aeon".into(),
            cli: "codex".into(),
            args: vec![],
            sender_pid: 10,
            sender_user: "me".into(),
            brief: "tasks/briefs/T1.md".into(),
            base: "main".into(),
        };
        let tree = Tree {
            brief: &|b| b == "tasks/briefs/T1.md",
            base: &|b| b == "main",
        };
        let mut log = Vec::new();
        let mut audit =
            |r: &DispatchRequest, d: &Result<(), String>| log.push(audit_line(r, d, "t"));
        assert_eq!(
            admit_dispatch(&ok, "me", |_| false, &installed, &tree, &mut audit),
            Ok(())
        );
        let other = DispatchRequest {
            sender_user: "you".into(),
            ..ok.clone()
        };
        assert!(
            admit_dispatch(&other, "me", |_| false, &installed, &tree, &mut audit)
                .unwrap_err()
                .contains("another user")
        );
        assert!(
            admit_dispatch(&ok, "me", |p| p == 10, &installed, &tree, &mut audit)
                .unwrap_err()
                .contains("inside the run's tree")
        );
        let missing = DispatchRequest {
            cli: "grok".into(),
            ..ok.clone()
        };
        assert!(
            admit_dispatch(&missing, "me", |_| false, &installed, &tree, &mut audit)
                .unwrap_err()
                .contains("not an installed CLI")
        );
        let bad = DispatchRequest {
            task: "T1".into(),
            ..ok.clone()
        };
        assert!(admit_dispatch(&bad, "me", |_| false, &installed, &tree, &mut audit).is_err());
        assert_eq!(log.len(), 5);
        assert!(log[0].contains("admitted") && log[1].contains("another user"));
        assert!(
            log[0].contains("\"brief\":\"tasks/briefs/T1.md\"")
                && log[0].contains("\"base\":\"main\"")
        );
        let refused = |r: DispatchRequest, log: &mut Vec<String>| {
            let mut audit =
                |r: &DispatchRequest, d: &Result<(), String>| log.push(audit_line(r, d, "t"));
            admit_dispatch(&r, "me", |_| false, &installed, &tree, &mut audit).unwrap_err()
        };
        let mut log = Vec::new();
        for (brief, why) in [
            ("../secrets/T1.md", "brief outside the project folder"),
            ("/etc/T1.md", "brief outside the project folder"),
            ("C:/x/T1.md", "brief outside the project folder"),
            ("tasks\\..\\..\\T1.md", "brief outside the project folder"),
            ("", "brief outside the project folder"),
            ("tasks/briefs/T2.md", "brief missing"),
        ] {
            let r = DispatchRequest {
                brief: brief.into(),
                ..ok.clone()
            };
            assert!(refused(r, &mut log).contains(why), "{brief}");
        }
        for (base, why) in [
            ("feature", "base branch missing"),
            ("--upload-pack=x", "base is not a branch name"),
            ("main..evil", "base is not a branch name"),
            ("", "base is not a branch name"),
        ] {
            let r = DispatchRequest {
                base: base.into(),
                ..ok.clone()
            };
            assert!(refused(r, &mut log).contains(why), "{base}");
        }
        assert_eq!(log.len(), 10, "every refusal is audited");
        assert!(log[5].contains("brief missing") && log[6].contains("base branch missing"));
    }

    #[test]
    fn grok_and_agy_probes_turn_into_readings() {
        let grok = r#"{"status":"ok","partialFailure":null,"period":"weekly","usedPercent":61.5,"resetsAt":"2026-12-28T00:00:00Z"}"#;
        let rs = probe_readings(&GROK_USAGE, grok);
        assert_eq!(rs.len(), 1);
        assert_eq!((rs[0].window, rs[0].used_pct), ("weekly", 61.5));
        assert!(rs[0].resets_at.starts_with("2026-12-28T00:00:00"));
        assert!(probe_readings(&GROK_USAGE, "not json").is_empty());
        let agy = "Gemini Models\tWeekly Limit Remaining\t75%\t2026-12-28T00:00:00Z\n\
                   Gemini Models\tFive Hour Limit Remaining\t10%\t2026-12-21T15:00:00Z\n";
        let rs = probe_readings(&AGY_USAGE, agy);
        let got: Vec<_> = rs.iter().map(|r| (r.window, r.used_pct)).collect();
        assert_eq!(got, [("weekly", 25.), ("5h", 90.)]);
        // The table wires them: grok and agy probe, gemini has none.
        let by = |n: &str| CLIS.iter().find(|c| c.name == n).unwrap();
        assert_eq!(by("grok").probe.unwrap().args, ["usage", "--json"]);
        assert_eq!(by("agy").probe.unwrap().args, ["usage"]);
        assert!(by("gemini").probe.is_none());
        assert!(by("claude").probe.is_none() && by("codex").probe.is_none());
    }

    /// `grok usage --json` of Grok 2.0.25, as printed.
    const GROK_2: &str = r#"{
  "status": "ok",
  "plan": "Premium",
  "period": "weekly",
  "usedPercent": 3.401950162513543,
  "resetsAt": "2026-12-28T18:04:11Z",
  "payAsYouGo": {
    "mode": "unlimited",
    "usedCents": 0
  },
  "partialFailure": null
}
"#;

    #[test]
    fn a_fractional_grok_reading_is_kept_whole_and_shown_rounded() {
        let rs = probe_readings(&GROK_USAGE, GROK_2);
        assert_eq!(rs.len(), 1);
        assert_eq!(
            (rs[0].window, rs[0].used_pct),
            ("weekly", 3.401950162513543)
        );
        assert_eq!(rs[0].resets_at, "2026-12-28T18:04:11.000000000Z");
        let root = tree();
        let at = "2026-12-21T19:00:00Z";
        crate::store::record::append(root.path(), reading_event("Grok", &rs[0], at)).unwrap();
        let now = at.parse().unwrap();
        let usage = crate::store::readings(root.path(), now);
        assert_eq!(usage["Grok"].balance(), "96.6%");
    }

    #[test]
    fn a_usage_probe_gets_longer_than_a_version_call() {
        struct Limits(Vec<(String, u64)>);
        impl Runner for Limits {
            fn output(&mut self, _: &Path, args: &[&str], limit: Duration) -> Option<String> {
                self.0.push((args.join(" "), limit.as_secs()));
                None
            }
        }
        let t = tree();
        touch(&t.path().join(exe("grok")));
        let mut r = Limits(Vec::new());
        survey(CLIS, &[t.path().to_owned()], &mut r, "2026-12-21T10:00:00Z");
        let asked = [("--version".into(), 5), ("usage --json".into(), 20)];
        assert_eq!(r.0, asked);
    }

    #[test]
    fn a_slow_scan_holds_up_nobody() {
        let mut s = Scanner::new(PathBuf::from("unused"));
        let t0 = std::time::Instant::now();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (tell, done) = std::sync::mpsc::channel();
        // This scan ends only after `start` has returned to its caller.
        assert!(s.start(t0, false, move || {
            let _ = wait.recv_timeout(Duration::from_secs(10));
            let _ = tell.send(std::thread::current().id());
        }));
        assert!(!s.due(t0 + EVERY, true), "one at a time");
        go.send(()).unwrap();
        assert_ne!(done.recv().unwrap(), std::thread::current().id());
    }

    #[test]
    fn survey_records_grok_usage() {
        let t = tree();
        touch(&t.path().join(exe("grok")));
        let mut r = Canned(BTreeMap::from([
            ("grok --version".into(), "grok 1.2.3".into()),
            (
                "grok usage --json".into(),
                r#"{"status":"ok","period":"weekly","usedPercent":40,"resetsAt":"2026-12-28T00:00:00Z"}"#.into(),
            ),
        ]));
        let (list, events) = survey(CLIS, &[t.path().to_owned()], &mut r, "2026-12-21T10:00:00Z");
        assert_eq!(list.len(), 1);
        assert!(list[0].probe.contains("1 readings"), "{}", list[0].probe);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["agent"], "Grok");
    }

    #[test]
    fn descends_walks_parents_to_a_run() {
        let parents = BTreeMap::from([(30u32, 20u32), (20, 10), (10, 1), (7, 7)]);
        let parent = |p: u32| parents.get(&p).copied();
        assert!(descends(30, parent, &[10]));
        assert!(descends(10, parent, &[10]));
        assert!(!descends(30, parent, &[99]));
        assert!(!descends(7, parent, &[10]));
        assert!(!descends(5, parent, &[10]));
    }

    #[test]
    fn scans_on_start_every_ten_minutes_and_on_demand() {
        let s = Scanner::new(PathBuf::from("unused"));
        let t0 = std::time::Instant::now();
        assert!(s.due(t0, false), "on start");
        let s = Scanner {
            last: Some(t0),
            ..Scanner::new(PathBuf::from("unused"))
        };
        assert!(!s.due(t0 + Duration::from_secs(60), false));
        assert!(s.due(t0 + Duration::from_secs(60), true), "on a key");
        assert!(s.due(t0 + EVERY, false), "every ten minutes");
        s.busy.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(!s.due(t0 + EVERY, true), "one at a time");
    }

    /// Opt-in: scan this machine for real (runs `--version`).
    #[test]
    #[ignore]
    fn integration_real_scan() {
        if std::env::var_os("AEON_INTEGRATION").as_deref() != Some("1".as_ref()) {
            return;
        }
        let root = tree();
        let lines = run_scan(root.path()).unwrap();
        eprintln!("{}", lines.join("\n"));
    }
}
