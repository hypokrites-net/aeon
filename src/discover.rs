// SPDX-License-Identifier: BSD-3-Clause
//! What Aeon finds on its own: installed agent CLIs (a data table, not code
//! per CLI), their versions and read-only provider probes turned into
//! readings. Everything here only reads: no prompt is sent, no key or token
//! is read, printed or stored.
use crate::agents::{AGY_USAGE, GROK_USAGE, Probe};
use crate::clock::{now, seconds};
use crate::quiet;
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

/// The readings a probe's output carries.
pub fn probe_readings(p: &Probe, out: &str) -> Vec<Reading> {
    let reading = |window: &&'static str| {
        let (used_pct, resets_at) = (p.parse)(out, window).ok()?;
        Some(Reading {
            window,
            used_pct,
            resets_at,
        })
    };
    p.windows.iter().filter_map(reading).collect()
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
    cli("ollama", "Ollama", "local", &["ollama"], None),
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

/// Where to look: PATH, then the known install places under `home`. A PATH
/// entry that depends on the current folder is no place: what is found is run.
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
            "Library/pnpm",
        ] {
            dirs.push(h.join(rel));
        }
    }
    if cfg!(windows) {
        if let Some(p) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(PathBuf::from(p).join("Programs"));
        }
    } else {
        dirs.push(PathBuf::from("/usr/local/bin"));
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
    }
    let mut seen = std::collections::BTreeSet::new();
    dirs.retain(|d| d.is_absolute() && seen.insert(d.clone()));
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

/// The first token that is a version: two to four numbers with dots, perhaps
/// with a release word as in `1.2rc1` and `0.8.5.post1`, and a short word
/// behind them as in `0.98.0-alpha.3`. An address or a key that begins with a
/// digit is none.
pub fn parse_version(output: &str) -> Option<String> {
    let version = |t: &&str| {
        let (numbers, word) = match t.find(['-', '+']) {
            Some(at) => (&t[..at], &t[at + 1..]),
            None => (*t, "0"),
        };
        let number = |n: &str| (1..=10).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit());
        let release = |n: &str| {
            let at = n.find(|c: char| !c.is_ascii_digit()).unwrap_or(n.len());
            let of = |word: &&str| n[at..].strip_prefix(*word).is_some_and(number);
            (at == 0 || number(&n[..at])) && ["a", "b", "rc", "post", "dev"].iter().any(of)
        };
        let (plainly, words): (Vec<_>, Vec<_>) = numbers.split('.').partition(|n| number(n));
        let first = numbers.split('.').next().is_some_and(number);
        let plain = |b: u8| b.is_ascii_alphanumeric() || b"-+.".contains(&b);
        first
            && plainly.len() <= 4
            && (2..=5).contains(&(plainly.len() + words.len()))
            && words.into_iter().all(release)
            && (1..=16).contains(&word.len())
            && word.bytes().all(plain)
    };
    output
        .split(|c: char| c.is_whitespace() || c == ',' || c == '(' || c == ')')
        .map(|t| t.trim_start_matches('v').trim_end_matches('.'))
        .find(version)
        .map(str::to_owned)
}

/// One quota reading a probe reported.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub window: &'static str,
    pub used_pct: f64,
    pub resets_at: String,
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

/// What the scan knows of one installed CLI, kept in `installed.json` for
/// each account of the system that scans.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Installed {
    pub cli: String,
    pub path: String,
    pub version: Option<String>,
    pub provider: String,
    pub probe: String,
    pub first_seen: String,
    pub last_seen: String,
    /// The mark of the system account that found it ([`crate::tools`]).
    pub os_account: Option<String>,
    /// Whether it is signed in, and the mark of the account, as far as it
    /// said so.
    pub signed_in: Option<bool>,
    pub account_mark: Option<String>,
    /// What the ledger was told of it last.
    pub(crate) recorded: Option<Map<String, Value>>,
}

impl Installed {
    fn to_json(&self) -> Value {
        let mut row = json!({"cli": self.cli, "path": self.path, "version": self.version,
               "provider": self.provider, "probe": self.probe,
               "first_seen": self.first_seen, "last_seen": self.last_seen});
        for (key, value) in [
            ("os_account", json!(self.os_account)),
            ("signed_in", json!(self.signed_in)),
            ("account_mark", json!(self.account_mark)),
        ] {
            if !value.is_null() {
                row[key] = value;
            }
        }
        row
    }
    /// The same as it is kept.
    fn row(&self) -> Value {
        let mut row = self.to_json();
        if let Some(recorded) = &self.recorded {
            row["recorded"] = json!(recorded);
        }
        row
    }
    fn from_json(v: &Value) -> Option<Self> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        Some(Self {
            cli: s("cli")?,
            path: s("path")?,
            // Both go into the ledger, whoever wrote this file.
            version: s("version").filter(|v| parse_version(v).as_ref() == Some(v)),
            provider: s("provider").unwrap_or_default(),
            probe: s("probe").unwrap_or_default(),
            first_seen: s("first_seen")?,
            last_seen: s("last_seen")?,
            os_account: s("os_account"),
            signed_in: v["signed_in"].as_bool(),
            account_mark: s("account_mark").filter(|m| crate::tools::is_mark(m)),
            recorded: v["recorded"].as_object().cloned(),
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

/// The version the last scan found of the CLI `name`. Starts nothing.
pub fn known_version(root: &Path, name: &str) -> Option<String> {
    load(root).into_iter().find(|i| i.cli == name)?.version
}

/// What the last scan stored, None before the first; an error when the file
/// is damaged.
fn stored(root: &Path) -> io::Result<Option<Vec<Installed>>> {
    let path = installed_file(root);
    let bytes = match std::fs::read(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        read => read.map_err(|e| crate::files::at(&path, e))?,
    };
    let rows = serde_json::from_slice::<Value>(&bytes).ok();
    let rows = rows.as_ref().and_then(Value::as_array).ok_or_else(|| {
        let e = io::Error::new(io::ErrorKind::InvalidData, "not a list of scanned CLIs");
        crate::files::at(&path, e)
    })?;
    Ok(Some(rows.iter().filter_map(Installed::from_json).collect()))
}

/// What the last scan of this account found; nothing when it cannot be read.
pub fn load(root: &Path) -> Vec<Installed> {
    let rows = stored(root).ok().flatten().unwrap_or_default();
    own(root, rows)
}

/// Those of `rows` that this system account found: Windows and the WSL may
/// share a state dir, and neither starts the programs of the other. Rows from
/// before accounts were told apart are anybody's.
fn own(root: &Path, mut rows: Vec<Installed>) -> Vec<Installed> {
    let me = crate::tools::me(root);
    rows.retain(|i| i.os_account.is_none() || i.os_account == me);
    rows
}

/// What the last scan found, for `aeon --installed`: a table, or the stored
/// rows as JSON. Starts nothing; `aeon scan` refreshes it.
pub fn installed(root: &Path, json: bool) -> io::Result<String> {
    let none = || {
        let why = "no scan is stored yet: run `aeon scan`";
        io::Error::new(io::ErrorKind::NotFound, why)
    };
    let rows = own(root, stored(root)?.ok_or_else(none)?);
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
        ..Installed::default()
    };
    let lines: Vec<_> = std::iter::once(&head)
        .chain(&rows)
        .map(Installed::line)
        .collect();
    Ok(lines.join("\n"))
}

/// Of a CLI that has a usage command and was never asked with it.
const NOT_ASKED: &str = "not asked yet";

/// Merge a scan into what was known: first_seen kept, last_seen moved, and
/// what a CLI did not tell this time stays as it was. CLIs not seen this time
/// stay with their old last_seen, and so do those of other system accounts.
pub fn merge(old: Vec<Installed>, new: Vec<Installed>) -> Vec<Installed> {
    let key = |i: &Installed| (i.os_account.clone(), i.cli.clone());
    let mut by: BTreeMap<_, Installed> = old.into_iter().map(|i| (key(&i), i)).collect();
    for mut n in new {
        let was = by.remove(&key(&n));
        // From before system accounts were told apart.
        if let Some(o) = was.or_else(|| by.remove(&(None, n.cli.clone()))) {
            n.first_seen = o.first_seen;
            n.recorded = o.recorded;
            n.version = n.version.or(o.version);
            if n.probe == NOT_ASKED {
                n.probe = o.probe;
            }
            if n.signed_in.is_none() {
                (n.signed_in, n.account_mark) = (o.signed_in, o.account_mark);
            }
        }
        by.insert(key(&n), n);
    }
    by.into_values().collect()
}

/// How long a CLI may take to say its version.
const VERSION_LIMIT: Duration = Duration::from_secs(5);
/// How long a usage command may take: `grok usage` starts a background
/// service first, which takes more than 5 s on a busy machine.
pub(crate) const PROBE_LIMIT: Duration = Duration::from_secs(20);

/// The most bytes that such an answer has.
pub(crate) const PRINTS: u64 = 64 * 1024;

/// Runs a read-only command and returns its stdout, or None when it fails to
/// start or takes longer than `limit`.
pub trait Runner {
    fn output(&mut self, program: &Path, args: &[&str], limit: Duration) -> Option<String>;
    /// The same with what it prints as errors: some CLIs say there whether
    /// they are signed in.
    fn all(&mut self, program: &Path, args: &[&str], limit: Duration) -> Option<String> {
        self.output(program, args, limit)
    }
}

/// The real runner: no window, no stdin.
pub struct System;

impl Runner for System {
    fn output(&mut self, program: &Path, args: &[&str], limit: Duration) -> Option<String> {
        let mut command = quiet::command(program);
        let out = quiet::output(command.args(args), vec![], limit, PRINTS).ok()?;
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn all(&mut self, program: &Path, args: &[&str], limit: Duration) -> Option<String> {
        let mut command = quiet::command(program);
        command.args(args).stderr(std::process::Stdio::piped());
        let out = quiet::output(&mut command, vec![], limit, PRINTS).ok()?;
        let both = [out.stdout, vec![b'\n'], out.stderr].concat();
        Some(String::from_utf8_lossy(&both).into_owned())
    }
}

/// Ask one CLI for its usage: what the installed list says of it, and the
/// events to record.
fn probe(
    c: &Cli,
    path: &Path,
    runner: &mut dyn Runner,
    at: &str,
) -> (String, Vec<Map<String, Value>>) {
    let Some(p) = c.probe else {
        return ("installed, no probe".into(), Vec::new());
    };
    let Some(out) = runner.output(path, &p.command[1..], PROBE_LIMIT) else {
        let failed = failed_event(c.agent, "no answer", at);
        return ("probe failed".into(), vec![failed]);
    };
    let readings = probe_readings(&p, &out);
    let mut events = Vec::new();
    if readings.is_empty() {
        events.push(failed_event(c.agent, "no reading in the answer", at));
    }
    events.extend(readings.iter().map(|r| reading_event(c.agent, r, at)));
    let said = format!("probed {at} ({} readings)", readings.len());
    (said, events)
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
        let (probe, found) = probe(c, &f.path, runner, at);
        // Nobody who is signed out has figures.
        let read = found.iter().any(|e| !e.contains_key("failed"));
        events.extend(found);
        list.push(Installed {
            cli: c.name.into(),
            path: f.path.display().to_string(),
            version,
            provider: c.provider.into(),
            probe,
            first_seen: at.into(),
            last_seen: at.into(),
            signed_in: read.then_some(true),
            ..Installed::default()
        });
    }
    (list, events)
}

/// `aeon scan [--root DIR]`: survey, merge into installed.json, record
/// readings and what is new about the tools; returns the view's lines.
pub fn run_scan(root: &Path) -> io::Result<Vec<String>> {
    let at = seconds(now());
    let (list, events) = survey(CLIS, &own_dirs(), &mut System, &at);
    for e in events {
        crate::store::record::append(root, e)?;
    }
    let merged = take_in(root, list, &mut System, &at)?;
    let merged = own(root, merged);
    Ok(merged.iter().map(Installed::line).collect())
}

/// Ask the tools of a scan for their sign-in, merge the scan into
/// installed.json and write into the ledger what is new about them.
fn take_in(
    root: &Path,
    mut list: Vec<Installed>,
    runner: &mut dyn Runner,
    at: &str,
) -> io::Result<Vec<Installed>> {
    let me = crate::tools::me(root);
    if me.is_some() {
        crate::tools::ask(root, &mut list, runner);
    }
    for row in &mut list {
        row.os_account = me.clone();
    }
    tell(root, me, at, |old| merge(old, list))
}

/// Change the stored list, and write into the ledger what is new about the
/// tools of the system account `me`.
fn tell(
    root: &Path,
    me: Option<String>,
    at: &str,
    change: impl FnOnce(Vec<Installed>) -> Vec<Installed>,
) -> io::Result<Vec<Installed>> {
    let mut done = Ok(());
    let list = update(root, |old| {
        let mut list = change(old);
        if let Some(me) = me {
            let keys = crate::sign::system(root);
            done = crate::tools::record(root, &*keys, &me, &mut list, at);
        }
        list
    })?;
    done.map_err(io::Error::other)?;
    Ok(list)
}

/// Write into the ledger what is new about the tools without looking again.
pub(crate) fn settle(root: &Path) -> io::Result<()> {
    let me = crate::tools::me(root);
    tell(root, me, &seconds(now()), |old| old).map(drop)
}

/// Where this user's programs are.
pub(crate) fn own_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    let mut dirs = search_dirs(std::env::var_os("PATH"), home.map(PathBuf::from).as_deref());
    dirs.extend(crate::settings::here().paths("providers.folders"));
    dirs
}

/// Change the stored list. The search and the readings run side by side, and
/// so may other programs: each waits for the one before it.
fn update(
    root: &Path,
    change: impl FnOnce(Vec<Installed>) -> Vec<Installed>,
) -> io::Result<Vec<Installed>> {
    let path = installed_file(root);
    let _one = crate::files::change(&path)?;
    let list = change(stored(root)?.unwrap_or_default());
    let rows = Value::Array(list.iter().map(Installed::row).collect());
    crate::files::replace(&path, crate::canonical::text(&rows).as_bytes())?;
    Ok(list)
}

/// Find the installed CLIs and their versions, and ask none for its usage.
pub(crate) fn look_up(
    root: &Path,
    dirs: &[PathBuf],
    runner: &mut dyn Runner,
    at: &str,
) -> io::Result<()> {
    let quiet: Vec<_> = CLIS.iter().map(|c| Cli { probe: None, ..*c }).collect();
    let (mut list, _) = survey(&quiet, dirs, runner, at);
    for found in &mut list {
        let asks = |c: &Cli| c.name == found.cli && c.probe.is_some();
        if CLIS.iter().any(asks) {
            found.probe = NOT_ASKED.into();
        }
    }
    take_in(root, list, runner, at).map(drop)
}

/// What came of asking one CLI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asked {
    Read,
    Failed,
    /// It is not installed.
    Absent,
}

/// Ask the installed CLI of this name for its usage and record the answer.
pub(crate) fn ask(root: &Path, name: &str) -> Asked {
    ask_with(root, name, &own_dirs(), &mut System, || seconds(now()))
}

fn ask_with(
    root: &Path,
    name: &str,
    dirs: &[PathBuf],
    runner: &mut dyn Runner,
    at: impl Fn() -> String,
) -> Asked {
    let own = |c: &&Cli| c.name == name && c.probe.is_some();
    let Some(c) = CLIS.iter().find(own) else {
        return Asked::Absent;
    };
    let Some(found) = scan(&[*c], dirs).pop() else {
        return Asked::Absent;
    };
    let at = at();
    let (said, events) = probe(c, &found.path, runner, &at);
    let mut asked = Asked::Read;
    for e in events {
        let failed = e.contains_key("failed");
        if crate::store::record::append(root, e).is_err() || failed {
            asked = Asked::Failed;
        }
    }
    // Only `aeon --installed` shows this. The next search writes a record,
    // where it is one that the tool is signed in.
    let me = crate::tools::me(root);
    let signed_in = (asked == Asked::Read).then_some(true);
    let _ = update(root, |mut old| {
        let mine =
            |o: &&mut Installed| o.cli == name && (o.os_account.is_none() || o.os_account == me);
        match old.iter_mut().find(mine) {
            Some(row) => {
                row.probe = said;
                row.signed_in = signed_in.or(row.signed_in);
            }
            None => old.push(Installed {
                cli: name.into(),
                path: found.path.display().to_string(),
                provider: c.provider.into(),
                probe: said,
                first_seen: at.clone(),
                last_seen: at,
                os_account: me,
                signed_in,
                ..Installed::default()
            }),
        }
        old
    });
    asked
}

/// How often the live view looks for installed CLIs on its own.
pub const EVERY: Duration = Duration::from_secs(10 * 60);

/// The live view's search for installed CLIs: on start, every `EVERY`, and on
/// demand; one at a time, off the view's thread. It asks none for its usage:
/// each provider has a countdown of its own for that.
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
            let _ = look_up(
                &root,
                &own_dirs(),
                &mut System,
                &seconds(crate::clock::now()),
            );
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
mod tests;
