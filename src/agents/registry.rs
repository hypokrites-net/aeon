// SPDX-License-Identifier: BSD-3-Clause
//! Aeon's own agent registry (T1449): `agents.json` in Aeon's home
//! (AEON_HOME, else the platform's config directory, overridden by
//! `--root`). Agents arrive built in, enrolled through the CLI or MCP, or
//! discovered by watching the machine ([`observe`]). No entry leaves the
//! registry because its agent is not running; only `remove` takes one out.
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

pub const FILE: &str = "agents.json";
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_AGENTS: usize = 4096;
pub const HOSTS: [&str; 3] = ["subscription", "openrouter", "local"];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    #[default]
    Builtin,
    Enrolled,
    Discovered,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub host: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cli: Option<String>,
    pub models: Vec<String>,
    /// Allowed efforts per model: the model·effort pairs.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub pairs: BTreeMap<String, Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
    pub source: Source,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_seen: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
    /// The model·effort pairs that had a recorded instance ("?" = no effort).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub seen: BTreeMap<String, Vec<String>>,
}

impl Entry {
    /// Every model·effort pair; a model without efforts gives (model, None).
    pub fn pair_list(&self) -> Vec<(String, Option<String>)> {
        let mut out = Vec::new();
        let mut models = self.models.clone();
        for m in self.pairs.keys() {
            if !models.contains(m) {
                models.push(m.clone());
            }
        }
        for m in models {
            match self.pairs.get(&m).filter(|e| !e.is_empty()) {
                Some(efforts) => out.extend(efforts.iter().map(|e| (m.clone(), Some(e.clone())))),
                None => out.push((m, None)),
            }
        }
        out
    }

    fn add_pair(&mut self, model: &str, effort: Option<&str>) {
        if !self.models.iter().any(|m| m == model) {
            self.models.push(model.into());
        }
        if let Some(effort) = effort {
            let efforts = self.pairs.entry(model.into()).or_default();
            if !efforts.iter().any(|e| e == effort) {
                efforts.push(effort.into());
            }
        }
    }
}

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg.into())
}

fn now() -> String {
    chrono::DateTime::<Utc>::from(std::time::SystemTime::now())
        .to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub fn valid_name(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.len() > 256
        || name.starts_with('_')
        || name.chars().any(char::is_control)
    {
        return Err(invalid(format!("invalid agent name: {name:?}")));
    }
    Ok(())
}

fn valid_host(host: &str) -> io::Result<()> {
    if HOSTS.contains(&host) {
        Ok(())
    } else {
        Err(invalid(format!(
            "host must be subscription, openrouter or local, not {host:?}"
        )))
    }
}

/// Aeon's home: AEON_HOME, else the platform's config dir for aeon.
pub fn home() -> PathBuf {
    home_with(|k| env::var_os(k))
}

fn home_with(get: impl Fn(&str) -> Option<std::ffi::OsString>) -> PathBuf {
    let var = |k: &str| get(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(dir) = var("AEON_HOME") {
        return dir;
    }
    let base = if cfg!(windows) {
        var("APPDATA")
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|h| h.join("Library/Application Support"))
    } else {
        var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|h| h.join(".config")))
    };
    base.unwrap_or_else(|| PathBuf::from(".")).join("aeon")
}

/// The built-in clients, the only seed of a new registry.
pub fn builtins() -> BTreeMap<String, Entry> {
    super::CLIENTS
        .iter()
        .map(|&(name, client, cli, _)| {
            let router = matches!(client, super::Client::DeepSeek | super::Client::Aider);
            (
                name.to_owned(),
                Entry {
                    host: if router { "openrouter" } else { "subscription" }.into(),
                    cli: cli.map(str::to_owned),
                    source: Source::Builtin,
                    ..Entry::default()
                },
            )
        })
        .collect()
}

fn read_map(path: &Path) -> io::Result<BTreeMap<String, Value>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized agent file",
        ));
    }
    let mut map: BTreeMap<String, Value> =
        serde_json::from_slice(&bytes).map_err(|e| crate::store::at(path, e.into()))?;
    if map.len() > MAX_AGENTS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "too many agents",
        ));
    }
    map.retain(|k, _| !k.starts_with('_'));
    Ok(map)
}

/// The registry file of one home.
#[derive(Debug)]
pub struct Book {
    path: PathBuf,
    pub agents: BTreeMap<String, Entry>,
}

impl Book {
    /// Read `HOME/agents.json`; a home without one holds the built-ins.
    pub fn open(home: &Path) -> io::Result<Self> {
        let path = home.join(FILE);
        let agents = if path.try_exists()? {
            read_map(&path)?
                .into_iter()
                .map(|(name, v)| {
                    valid_name(&name).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                    Ok((name, serde_json::from_value(v)?))
                })
                .collect::<io::Result<_>>()?
        } else {
            builtins()
        };
        Ok(Self { path, agents })
    }

    pub fn save(&self) -> io::Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, crate::canonical::to_vec_pretty(&self.agents)?)?;
        fs::rename(&tmp, &self.path)
    }

    pub fn add(&mut self, name: &str, mut entry: Entry) -> io::Result<()> {
        valid_name(name)?;
        valid_host(&entry.host)?;
        if self.agents.keys().any(|k| k.eq_ignore_ascii_case(name)) {
            return Err(invalid(format!("{name} is already enrolled; use set")));
        }
        entry.source = Source::Enrolled;
        entry.first_seen.get_or_insert_with(now);
        self.agents.insert(name.into(), entry);
        Ok(())
    }

    fn key(&self, name: &str) -> io::Result<String> {
        self.agents
            .keys()
            .find(|k| k.eq_ignore_ascii_case(name))
            .cloned()
            .ok_or_else(|| invalid(format!("{name} is not enrolled")))
    }

    pub fn set(&mut self, name: &str, patch: &Patch) -> io::Result<()> {
        let key = self.key(name)?;
        if let Some(host) = &patch.host {
            valid_host(host)?;
        }
        let entry = self.agents.get_mut(&key).unwrap();
        patch.apply(entry);
        Ok(())
    }

    pub fn remove(&mut self, name: &str) -> io::Result<Entry> {
        let key = self.key(name)?;
        Ok(self.agents.remove(&key).unwrap())
    }

    /// Enrol every agent of a roster file the user names (planning's
    /// models.json shape): new agents are added, known ones gain models.
    pub fn import(&mut self, file: &Path) -> io::Result<usize> {
        let mut count = 0;
        for (name, v) in read_map(file)? {
            valid_name(&name)?;
            let mut entry: Entry = serde_json::from_value(v)?;
            if !HOSTS.contains(&entry.host.as_str()) {
                entry.host = if name.ends_with("-OR") {
                    "openrouter"
                } else {
                    "subscription"
                }
                .into();
            }
            match self.key(&name) {
                Ok(key) => {
                    let known = self.agents.get_mut(&key).unwrap();
                    for (m, e) in entry.pair_list() {
                        known.add_pair(&m, e.as_deref());
                    }
                    known.default = known.default.take().or(entry.default);
                    known.default_effort = known.default_effort.take().or(entry.default_effort);
                }
                Err(_) => self.add(&name, entry)?,
            }
            count += 1;
        }
        Ok(count)
    }

    /// Record one sighting. New agents enter as discovered; known agents
    /// keep their source and gain the model·effort pair seen.
    pub fn observe(
        &mut self,
        name: &str,
        host: &str,
        model: Option<&str>,
        effort: Option<&str>,
        evidence: &str,
    ) -> io::Result<()> {
        valid_name(name)?;
        valid_host(host)?;
        let at = now();
        let key = self.key(name).unwrap_or_else(|_| name.to_owned());
        let entry = self.agents.entry(key).or_insert_with(|| Entry {
            host: host.into(),
            source: Source::Discovered,
            ..Entry::default()
        });
        entry.first_seen.get_or_insert_with(|| at.clone());
        entry.last_seen = Some(at);
        if let Some(model) = model {
            entry.add_pair(model, effort);
            let efforts = entry.seen.entry(model.into()).or_default();
            let effort = effort.unwrap_or("?");
            if !efforts.iter().any(|e| e == effort) {
                efforts.push(effort.into());
            }
        }
        if !evidence.is_empty() && !entry.evidence.iter().any(|e| e == evidence) {
            entry.evidence.push(evidence.chars().take(256).collect());
            if entry.evidence.len() > 16 {
                entry.evidence.remove(0);
            }
        }
        Ok(())
    }

    pub fn to_json(&self) -> Value {
        json!(self.agents)
    }
}

/// Discovery's entry point: record a sighting in `home`'s registry.
pub fn observe(
    home: &Path,
    name: &str,
    host: &str,
    model: Option<&str>,
    effort: Option<&str>,
    evidence: &str,
) -> io::Result<()> {
    let mut book = Book::open(home)?;
    book.observe(name, host, model, effort, evidence)?;
    book.save()
}

/// The model and effort an agent CLI was launched with, read from its argv.
pub fn launch_pair(args: &[OsString]) -> (Option<String>, Option<String>) {
    let args: Vec<_> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let (mut model, mut effort) = (None, None);
    for (i, a) in args.iter().enumerate() {
        let next = || args.get(i + 1).cloned();
        let (key, inline) = match a.split_once('=') {
            Some((k, v)) if k.starts_with('-') => (k, Some(v.to_owned())),
            _ => (a.as_str(), None),
        };
        match key {
            "--model" | "-m" => model = inline.or_else(next),
            "--effort" | "--reasoning-effort" => effort = inline.or_else(next),
            "-c" | "--config" => {
                if let Some(v) = next().and_then(|kv| {
                    kv.strip_prefix("model_reasoning_effort=")
                        .map(str::to_owned)
                }) {
                    effort = Some(v.trim_matches('"').to_owned());
                }
            }
            _ => {}
        }
    }
    (model, effort)
}

/// One OS event about a process: what the collector (ETW/WMI, eBPF or
/// /proc; a later task) sees. Nothing here comes from a ledger.
#[derive(Debug, Default, Clone)]
pub struct ProcessEvent {
    pub agent: String,
    pub host: String,
    pub pid: u32,
    pub argv: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub title: Option<String>,
}

/// A T#### task id from OS-visible process data: argv, then cwd, then title.
pub fn task_from(event: &ProcessEvent) -> Option<String> {
    fn find(text: &str) -> Option<String> {
        let b = text.as_bytes();
        (0..b.len()).find_map(|i| {
            let start = b[i] == b'T' && (i == 0 || !b[i - 1].is_ascii_alphanumeric());
            let digits = b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
            (start && (3..=6).contains(&digits)).then(|| {
                let end = i + 1 + digits;
                let tail = b[end..]
                    .iter()
                    .take_while(|c| c.is_ascii_lowercase())
                    .count();
                text[i..end + tail].to_owned()
            })
        })
    }
    event
        .argv
        .iter()
        .find_map(|a| find(&a.to_string_lossy()))
        .or_else(|| find(&event.cwd.as_ref()?.to_string_lossy()))
        .or_else(|| find(event.title.as_deref()?))
}

impl Book {
    /// Record an instance from an OS process event: model·effort from argv.
    pub fn observe_process(&mut self, event: &ProcessEvent) -> io::Result<Option<String>> {
        let (model, effort) = launch_pair(&event.argv);
        let task = task_from(event);
        let evidence = format!(
            "pid {}{}",
            event.pid,
            task.as_deref()
                .map(|t| format!(" task {t}"))
                .unwrap_or_default()
        );
        self.observe(
            &event.agent,
            &event.host,
            model.as_deref(),
            effort.as_deref(),
            &evidence,
        )?;
        Ok(task)
    }
}

/// Agents with a recorded instance, for the view: name, host and the
/// model·effort pairs that ran. Never-seen agents are left out.
pub fn visible(agents: &BTreeMap<String, Entry>) -> Vec<(&str, &Entry)> {
    agents
        .iter()
        .filter(|(_, e)| e.last_seen.is_some())
        .map(|(n, e)| (n.as_str(), e))
        .collect()
}

/// Fields `add` and `set` take; `None` leaves a field as it is.
#[derive(Debug, Default, Clone)]
pub struct Patch {
    pub host: Option<String>,
    pub cli: Option<String>,
    pub models: Vec<String>,
    pub pairs: Vec<(String, Vec<String>)>,
    pub default: Option<String>,
    pub default_effort: Option<String>,
}

impl Patch {
    fn apply(&self, entry: &mut Entry) {
        if let Some(h) = &self.host {
            entry.host = h.clone();
        }
        if let Some(c) = &self.cli {
            entry.cli = Some(c.clone());
        }
        for m in &self.models {
            entry.add_pair(m, None);
        }
        // A model's efforts given again replace the ones it had.
        for (m, efforts) in &self.pairs {
            entry.add_pair(m, None);
            entry.pairs.insert(m.clone(), efforts.clone());
        }
        if let Some(d) = &self.default {
            entry.default = Some(d.clone());
        }
        if let Some(e) = &self.default_effort {
            entry.default_effort = Some(e.clone());
        }
    }

    pub fn entry(&self) -> Entry {
        let mut e = Entry::default();
        self.apply(&mut e);
        e
    }

    /// Read `MODEL=E1,E2` into a pair.
    pub fn pair(text: &str) -> io::Result<(String, Vec<String>)> {
        let (m, efforts) = text
            .split_once('=')
            .filter(|(m, e)| !m.is_empty() && !e.is_empty())
            .ok_or_else(|| invalid(format!("expected MODEL=EFFORT[,EFFORT], not {text:?}")))?;
        Ok((
            m.into(),
            efforts
                .split(',')
                .map(|e| e.trim().to_owned())
                .filter(|e| !e.is_empty())
                .collect(),
        ))
    }

    /// From an MCP argument object.
    pub fn from_json(args: &serde_json::Map<String, Value>) -> io::Result<Self> {
        let s = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_owned);
        let mut patch = Self {
            host: s("host"),
            cli: s("cli"),
            default: s("default"),
            default_effort: s("default_effort"),
            ..Self::default()
        };
        if let Some(models) = args.get("models") {
            patch.models = serde_json::from_value(models.clone())
                .map_err(|_| invalid("models must be an array of strings"))?;
        }
        if let Some(pairs) = args.get("pairs") {
            let map: BTreeMap<String, Vec<String>> = serde_json::from_value(pairs.clone())
                .map_err(|_| invalid("pairs must map each model to an array of efforts"))?;
            patch.pairs = map.into_iter().collect();
        }
        Ok(patch)
    }
}

fn line(name: &str, e: &Entry) -> String {
    let pairs = e
        .pair_list()
        .into_iter()
        .map(|(m, eff)| match eff {
            Some(eff) => format!("{m}·{eff}"),
            None => m,
        })
        .collect::<Vec<_>>();
    format!(
        "{name}  {}  {:?}  {}  last seen {}",
        e.host,
        e.source,
        if pairs.is_empty() {
            "–".into()
        } else {
            pairs.join(", ")
        },
        e.last_seen.as_deref().unwrap_or("–"),
    )
    .replace("Builtin", "builtin")
    .replace("Enrolled", "enrolled")
    .replace("Discovered", "discovered")
}

/// `aeon agents add|set|remove|list|import ...`
pub fn execute(args: Vec<OsString>) -> io::Result<String> {
    let bad = || {
        invalid(
            "expected agents list [--json] | add NAME --host H [--cli C] [--model M]... [--pair MODEL=E1,E2]... [--default M] [--effort E] | set NAME [same flags] | remove NAME | import FILE  [--root DIR]",
        )
    };
    let mut words = Vec::new();
    for a in args {
        words.push(a.into_string().map_err(|_| bad())?);
    }
    let mut it = words.into_iter();
    let action = it.next().ok_or_else(bad)?;
    let mut root = None;
    let mut json_out = false;
    let mut patch = Patch::default();
    let mut positional = Vec::new();
    while let Some(w) = it.next() {
        let mut value = || it.next().ok_or_else(bad);
        match w.as_str() {
            "--root" => root = Some(PathBuf::from(value()?)),
            "--json" => json_out = true,
            "--host" => patch.host = Some(value()?),
            "--cli" => patch.cli = Some(value()?),
            "--model" => patch.models.push(value()?),
            "--pair" => patch.pairs.push(Patch::pair(&value()?)?),
            "--default" => patch.default = Some(value()?),
            "--effort" => patch.default_effort = Some(value()?),
            s if s.starts_with("--") => return Err(bad()),
            _ => positional.push(w),
        }
    }
    let home = root.unwrap_or_else(home);
    let mut book = Book::open(&home)?;
    let one = |p: &[String]| match p {
        [n] => Ok(n.clone()),
        _ => Err(bad()),
    };
    let done = match action.as_str() {
        "list" if positional.is_empty() => {
            return Ok(if json_out {
                book.to_json().to_string()
            } else {
                book.agents
                    .iter()
                    .map(|(n, e)| line(n, e))
                    .collect::<Vec<_>>()
                    .join("\n")
            });
        }
        "add" => {
            let name = one(&positional)?;
            book.add(&name, patch.entry())?;
            format!("enrolled {name}")
        }
        "set" => {
            let name = one(&positional)?;
            book.set(&name, &patch)?;
            format!("updated {name}")
        }
        "remove" => {
            let name = one(&positional)?;
            book.remove(&name)?;
            format!("removed {name}")
        }
        "import" => {
            let file = one(&positional)?;
            format!("imported {} agents", book.import(Path::new(&file))?)
        }
        _ => return Err(bad()),
    };
    book.save()?;
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);
    impl Temp {
        fn new(tag: &str) -> Self {
            let d = env::temp_dir().join(
                format!(
                    "aeon-registry-{tag}-{}-{:?}",
                    std::process::id(),
                    std::time::SystemTime::now()
                )
                .replace([':', ' ', '{', '}', ','], "_"),
            );
            fs::create_dir_all(&d).unwrap();
            Self(d)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn home_is_the_variable_else_the_config_dir_and_creates_nothing() {
        let t = Temp::new("home");
        let base = if cfg!(target_os = "macos") {
            t.0.join("Library/Application Support")
        } else {
            t.0.clone()
        };
        let home = |named: Option<&str>| {
            home_with(|k| match k {
                "AEON_HOME" => named.map(OsString::from),
                "APPDATA" | "HOME" | "XDG_CONFIG_HOME" => Some(t.0.clone().into_os_string()),
                _ => None,
            })
        };
        assert_eq!(home(Some("new")), Path::new("new"));
        // An empty value counts as unset.
        assert_eq!(home(Some("")), base.join("aeon"));
        assert_eq!(home(None), base.join("aeon"));
        assert!(!base.join("aeon").exists());
    }

    fn event(agent: &str, argv: &[&str], cwd: &str) -> ProcessEvent {
        ProcessEvent {
            agent: agent.into(),
            host: "subscription".into(),
            pid: 7,
            argv: argv.iter().map(OsString::from).collect(),
            cwd: Some(cwd.into()),
            title: None,
        }
    }

    #[test]
    fn never_seen_agents_are_hidden_and_seen_ones_stay() {
        let t = Temp::new("visible");
        let mut book = Book::open(&t.0).unwrap();
        book.add(
            "Nemotron-OR",
            Patch {
                host: Some("openrouter".into()),
                ..Patch::default()
            }
            .entry(),
        )
        .unwrap();
        assert!(visible(&book.agents).is_empty());
        let codex = event(
            "Codex",
            &[
                "codex",
                "exec",
                "-m",
                "gpt-x",
                "-c",
                "model_reasoning_effort=\"high\"",
            ],
            "/w/wt-claude-T1449b",
        );
        assert_eq!(
            book.observe_process(&codex).unwrap().as_deref(),
            Some("T1449b")
        );
        book.save().unwrap();
        // The process has exited; a reload still shows the agent and its pair.
        let book = Book::open(&t.0).unwrap();
        let shown = visible(&book.agents);
        assert_eq!(shown.iter().map(|v| v.0).collect::<Vec<_>>(), ["Codex"]);
        assert_eq!(shown[0].1.seen["gpt-x"], ["high"]);
        assert_eq!(book.agents["Codex"].evidence, ["pid 7 task T1449b"]);
        let grok: Vec<OsString> = ["--model=grok-4.7", "--effort", "xhigh"]
            .iter()
            .map(OsString::from)
            .collect();
        assert_eq!(
            launch_pair(&grok),
            (Some("grok-4.7".into()), Some("xhigh".into()))
        );
        assert_eq!(task_from(&event("X", &["x"], "/home/u")), None);
    }

    fn run(home: &Path, args: &[&str]) -> io::Result<String> {
        let mut v: Vec<OsString> = args.iter().map(OsString::from).collect();
        v.push("--root".into());
        v.push(home.into());
        execute(v)
    }

    #[test]
    fn new_home_holds_builtins_only() {
        let t = Temp::new("seed");
        let book = Book::open(&t.0).unwrap();
        assert!(book.agents.contains_key("Grok"));
        assert!(!book.agents.contains_key("Nemotron-OR"));
        assert!(book.agents.values().all(|e| e.source == Source::Builtin));
        assert!(!t.0.join(FILE).exists());
    }

    #[test]
    fn cli_add_set_remove_list_round_trip() {
        let t = Temp::new("cli");
        run(
            &t.0,
            &[
                "add",
                "Nemotron-OR",
                "--host",
                "openrouter",
                "--model",
                "nvidia/nemotron",
            ],
        )
        .unwrap();
        run(
            &t.0,
            &[
                "set",
                "Grok",
                "--pair",
                "grok-4.6=medium,xhigh",
                "--pair",
                "grok-4.7=xhigh",
            ],
        )
        .unwrap();
        let list: Value = serde_json::from_str(&run(&t.0, &["list", "--json"]).unwrap()).unwrap();
        assert_eq!(list["Nemotron-OR"]["source"], "enrolled");
        assert_eq!(list["Nemotron-OR"]["host"], "openrouter");
        assert_eq!(
            list["Grok"]["pairs"]["grok-4.6"],
            json!(["medium", "xhigh"])
        );
        assert_eq!(list["Grok"]["source"], "builtin");
        let text = run(&t.0, &["list"]).unwrap();
        assert!(text.contains("grok-4.7·xhigh"), "{text}");
        assert!(run(&t.0, &["add", "nemotron-or", "--host", "openrouter"]).is_err());
        assert!(run(&t.0, &["add", "X", "--host", "cloud"]).is_err());
        assert!(run(&t.0, &["set", "Absent", "--model", "m"]).is_err());
        run(&t.0, &["remove", "Nemotron-OR"]).unwrap();
        let book = Book::open(&t.0).unwrap();
        assert!(!book.agents.contains_key("Nemotron-OR"));
        assert!(book.agents.contains_key("Grok"));
    }

    #[test]
    fn import_reads_only_the_named_file_once() {
        let t = Temp::new("import");
        let roster = t.0.join("roster.json");
        fs::write(
            &roster,
            r#"{"_generated":"x","Qwen-OR":{"models":["qwen/q3"],"default_effort":"none"},"Codex":{"models":["gpt"]}}"#,
        )
        .unwrap();
        assert_eq!(
            run(&t.0, &["import", roster.to_str().unwrap()]).unwrap(),
            "imported 2 agents"
        );
        fs::remove_file(&roster).unwrap();
        let book = Book::open(&t.0).unwrap();
        assert_eq!(book.agents["Qwen-OR"].host, "openrouter");
        assert_eq!(book.agents["Qwen-OR"].source, Source::Enrolled);
        assert_eq!(book.agents["Codex"].models, ["gpt"]);
        assert_eq!(book.agents["Codex"].source, Source::Builtin);
    }

    #[test]
    fn observed_agent_persists_across_reload() {
        let t = Temp::new("observe");
        observe(&t.0, "Seen", "local", Some("m1"), Some("high"), "pid 7").unwrap();
        observe(&t.0, "Seen", "local", Some("m1"), Some("low"), "pid 7").unwrap();
        let book = Book::open(&t.0).unwrap();
        let seen = &book.agents["Seen"];
        assert_eq!(seen.source, Source::Discovered);
        assert!(seen.first_seen.is_some() && seen.last_seen.is_some());
        assert_eq!(seen.pairs["m1"], ["high", "low"]);
        assert_eq!(seen.evidence, ["pid 7"]);
        // Built-ins stay alongside and a known agent keeps its source.
        assert!(book.agents.contains_key("Claude"));
        observe(&t.0, "claude", "subscription", None, None, "").unwrap();
        let book = Book::open(&t.0).unwrap();
        assert_eq!(book.agents["Claude"].source, Source::Builtin);
        assert!(book.agents["Claude"].last_seen.is_some());
        assert!(!book.agents.contains_key("claude"));
    }
}
