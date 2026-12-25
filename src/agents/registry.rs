// SPDX-License-Identifier: BSD-3-Clause
//! Aeon's own agent registry: `agents.json` in Aeon's home
//! (AEON_HOME, else the settings, else the platform's config directory, overridden by
//! `--root`). Agents arrive built in, enrolled through the CLI or MCP, or
//! discovered by watching the machine ([`Book::observe`]). No entry leaves the
//! registry because its agent is not running; only `remove` takes one out.
use crate::clock::{now, seconds};
use crate::wrong_line;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::File,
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
    /// No longer used: reports and profiles leave it out.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub retired: bool,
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

/// Aeon's home: AEON_HOME, else the folder that the settings name, else the
/// platform's config dir for aeon.
pub fn home() -> PathBuf {
    let named = crate::settings::here().path("providers.registry");
    home_with(crate::settings::var, named)
}

fn home_with(get: impl Fn(&str) -> Option<std::ffi::OsString>, named: Option<PathBuf>) -> PathBuf {
    let var = get("AEON_HOME").filter(|v| !v.is_empty());
    var.map(PathBuf::from)
        .or(named)
        .unwrap_or_else(|| usual(&get))
}

/// The platform's config dir for aeon.
pub(crate) fn usual(get: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> PathBuf {
    let var = |k: &str| get(k).filter(|v| !v.is_empty()).map(PathBuf::from);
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
        serde_json::from_slice(&bytes).map_err(|e| crate::files::at(path, e.into()))?;
    if map.len() > MAX_AGENTS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "too many agents",
        ));
    }
    map.retain(|k, _| !k.starts_with('_'));
    Ok(map)
}

/// The registry of one home.
#[derive(Debug)]
pub struct Book {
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
        Ok(Self { agents })
    }

    /// Change the registry of `home` and store it when that made a
    /// difference. Whoever else changes it waits, so no entry gets lost.
    pub fn change<T>(home: &Path, act: impl FnOnce(&mut Self) -> io::Result<T>) -> io::Result<T> {
        let path = home.join(FILE);
        let _one = crate::files::change(&path)?;
        let mut book = Self::open(home)?;
        let before = book.agents.clone();
        let done = act(&mut book)?;
        if book.agents != before {
            crate::files::replace(&path, &crate::canonical::to_vec_pretty(&book.agents)?)?;
        }
        Ok(done)
    }

    pub fn add(&mut self, name: &str, mut entry: Entry) -> io::Result<()> {
        valid_name(name)?;
        valid_host(&entry.host)?;
        if self.agents.keys().any(|k| k.eq_ignore_ascii_case(name)) {
            return Err(invalid(format!("{name} is already enrolled; use set")));
        }
        entry.source = Source::Enrolled;
        entry.first_seen.get_or_insert_with(|| seconds(now()));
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

    /// Enrol every agent of a roster file the user names: new agents are added, known ones gain models.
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
        let at = seconds(now());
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

/// Fields `add` and `set` take; `None` leaves a field as it is.
#[derive(Debug, Default, Clone)]
pub struct Patch {
    pub host: Option<String>,
    pub cli: Option<String>,
    pub models: Vec<String>,
    pub pairs: Vec<(String, Vec<String>)>,
    pub default: Option<String>,
    pub default_effort: Option<String>,
    pub retired: Option<bool>,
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
        entry.retired = self.retired.unwrap_or(entry.retired);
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
            retired: args.get("retired").and_then(Value::as_bool),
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
    let pairs = e.pair_list().into_iter().map(|(m, effort)| match effort {
        Some(effort) => format!("{m}·{effort}"),
        None => m,
    });
    let mut pairs = pairs.collect::<Vec<_>>().join(", ");
    if pairs.is_empty() {
        pairs = "–".into();
    }
    let source = format!("{:?}", e.source).to_lowercase();
    let retired = if e.retired { "  retired" } else { "" };
    let seen = e.last_seen.as_deref().unwrap_or("–");
    let host = &e.host;
    format!("{name}  {host}  {source}  {pairs}  last seen {seen}{retired}")
}

/// `aeon agents add|set|remove|list|import ...`
pub fn execute(args: Vec<OsString>) -> io::Result<String> {
    let mut words = Vec::new();
    for a in args {
        words.push(a.into_string().map_err(|_| wrong_line())?);
    }
    let mut it = words.into_iter();
    let action = it.next().ok_or_else(wrong_line)?;
    let mut root = None;
    let mut json_out = false;
    let mut patch = Patch::default();
    let mut positional = Vec::new();
    while let Some(w) = it.next() {
        let mut value = || it.next().ok_or_else(wrong_line);
        match w.as_str() {
            "--root" => root = Some(PathBuf::from(value()?)),
            "--json" => json_out = true,
            "--host" => patch.host = Some(value()?),
            "--cli" => patch.cli = Some(value()?),
            "--model" => patch.models.push(value()?),
            "--pair" => patch.pairs.push(Patch::pair(&value()?)?),
            "--default" => patch.default = Some(value()?),
            "--effort" => patch.default_effort = Some(value()?),
            "--retired" => {
                patch.retired = Some(match value()?.as_str() {
                    "yes" => true,
                    "no" => false,
                    _ => return Err(wrong_line()),
                })
            }
            s if s.starts_with("--") => return Err(wrong_line()),
            _ => positional.push(w),
        }
    }
    let home = root.unwrap_or_else(home);
    if action == "list" && positional.is_empty() {
        let book = Book::open(&home)?;
        let lines: Vec<_> = book.agents.iter().map(|(n, e)| line(n, e)).collect();
        return Ok(match json_out {
            true => book.to_json().to_string(),
            false => lines.join("\n"),
        });
    }
    let [name] = positional.as_slice() else {
        return Err(wrong_line());
    };
    Book::change(&home, |book| {
        Ok(match action.as_str() {
            "add" => {
                book.add(name, patch.entry())?;
                format!("enrolled {name}")
            }
            "set" => {
                book.set(name, &patch)?;
                format!("updated {name}")
            }
            "remove" => {
                book.remove(name)?;
                format!("removed {name}")
            }
            "import" => format!("imported {} agents", book.import(Path::new(name))?),
            _ => return Err(wrong_line()),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Temp(crate::scratch::Scratch);
    impl Temp {
        fn new(tag: &str) -> Self {
            Self(crate::scratch::test_dir(&format!("registry-{tag}")))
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
        let home = |named: Option<&str>, file: Option<&str>| {
            home_with(
                |k| match k {
                    "AEON_HOME" => named.map(OsString::from),
                    "APPDATA" | "HOME" | "XDG_CONFIG_HOME" => Some(t.0.clone().into_os_string()),
                    _ => None,
                },
                file.map(PathBuf::from),
            )
        };
        assert_eq!(home(Some("new"), None), Path::new("new"));
        assert_eq!(home(Some("new"), Some("file")), Path::new("new"));
        // An empty value counts as unset.
        assert_eq!(home(Some(""), Some("file")), Path::new("file"));
        assert_eq!(home(Some(""), None), base.join("aeon"));
        assert_eq!(home(None, None), base.join("aeon"));
        assert!(!base.join("aeon").exists());
    }

    #[test]
    fn the_settings_name_the_folder_of_the_registry() {
        let t = Temp::new("home-settings");
        let _trial = crate::settings::tests::trial(&t.0, "[providers]\nregistry = ~/list");
        assert_eq!(super::home(), t.0.join("list"));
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
        let observe = |name: &str, host: &str, model, effort, evidence: &str| {
            Book::change(&t.0, |book| {
                book.observe(name, host, model, effort, evidence)
            })
            .unwrap()
        };
        observe("Seen", "local", Some("m1"), Some("high"), "pid 7");
        observe("Seen", "local", Some("m1"), Some("low"), "pid 7");
        let book = Book::open(&t.0).unwrap();
        let seen = &book.agents["Seen"];
        assert_eq!(seen.source, Source::Discovered);
        assert!(seen.first_seen.is_some() && seen.last_seen.is_some());
        assert_eq!(seen.pairs["m1"], ["high", "low"]);
        assert_eq!(seen.evidence, ["pid 7"]);
        // Built-ins stay alongside and a known agent keeps its source.
        assert!(book.agents.contains_key("Claude"));
        observe("claude", "subscription", None, None, "");
        let book = Book::open(&t.0).unwrap();
        assert_eq!(book.agents["Claude"].source, Source::Builtin);
        assert!(book.agents["Claude"].last_seen.is_some());
        assert!(!book.agents.contains_key("claude"));
    }

    #[test]
    fn those_who_change_it_at_once_lose_nothing() {
        let t = Temp::new("at-once");
        std::thread::scope(|s| {
            for n in 0..8 {
                let home = &t.0;
                s.spawn(move || {
                    let name = format!("A{n}");
                    run(home, &["add", &name, "--host", "local"]).unwrap()
                });
            }
        });
        let book = Book::open(&t.0).unwrap();
        assert!((0..8).all(|n| book.agents.contains_key(&format!("A{n}"))));
        let here = || {
            let mut names: Vec<_> = fs::read_dir(&t.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        };
        assert_eq!(here(), [FILE, "agents.json.lock"]);
        // A file that cannot be read is no empty registry.
        fs::write(t.0.join(FILE), "{").unwrap();
        assert!(run(&t.0, &["add", "B", "--host", "local"]).is_err());
        assert_eq!(fs::read(t.0.join(FILE)).unwrap(), b"{");
    }

    #[test]
    fn an_agent_is_retired_and_taken_back() {
        let t = Temp::new("retired");
        let retired = || {
            super::super::Registry::load(&t.0)
                .unwrap()
                .retired()
                .join(" ")
        };
        run(&t.0, &["set", "grok", "--retired", "yes"]).unwrap();
        assert_eq!(retired(), "Grok");
        run(&t.0, &["set", "Grok", "--effort", "high"]).unwrap();
        assert!(run(&t.0, &["list"]).unwrap().contains("  retired"));
        assert!(run(&t.0, &["set", "Grok", "--retired", "maybe"]).is_err());
        run(&t.0, &["set", "Grok", "--retired", "no"]).unwrap();
        assert_eq!(retired(), "");
        let asked = serde_json::json!({"name": "Grok", "retired": true});
        let patch = Patch::from_json(asked.as_object().unwrap()).unwrap();
        assert_eq!(patch.retired, Some(true));
        assert!(
            !fs::read_to_string(t.0.join(FILE))
                .unwrap()
                .contains("retired")
        );
    }
}
