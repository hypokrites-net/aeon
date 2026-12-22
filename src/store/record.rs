// SPDX-License-Identifier: BSD-3-Clause
//! `aeon record ...`: how usage, cost, verdicts, quota readings and
//! settings reach Aeon's own state dir. Every line written is canonical JSON.
use serde_json::{Map, Value, json};
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const USAGE: &str = "expected record probe --agent A --window 5h|weekly|monthly --used-pct N --resets-at RFC3339 [--at RFC3339], \
record balance --agent A --usd-remaining N [--note TEXT] [--at RFC3339], \
record event JSON (a ledger event: start, end, verdict, outcome, progress, note, probe, balance, correction), \
record instance --agent A --client C [--host subscription|openrouter] [--model M [--effort E] [--runs N]] [--first-seen RFC3339] [--last-seen RFC3339] (an agent seen in recorded history, into instances.db), \
or record file NAME PATH (plans.md, models.json, off.json, capabilities.json, market-prices.json, notes.md, <Agent>[.started].json); optional --root DIR";

/// One `record` subcommand: its name, the flags it takes (each with a value;
/// `--root` is common to all) and what runs it.
pub struct Kind {
    pub name: &'static str,
    pub flags: &'static [&'static str],
    run: fn(&Path, &Kind, &[String]) -> io::Result<String>,
}

/// Every `record` subcommand. [`run`] looks a word up here and nowhere else,
/// so the command table and help can be checked against it.
pub const KINDS: &[Kind] = &[
    Kind {
        name: "probe",
        flags: &["--agent", "--window", "--used-pct", "--resets-at", "--at"],
        run: reading,
    },
    Kind {
        name: "balance",
        flags: &["--agent", "--usd-remaining", "--note", "--at"],
        run: reading,
    },
    Kind {
        name: "event",
        flags: &[],
        run: event,
    },
    Kind {
        name: "instance",
        flags: &[
            "--agent",
            "--client",
            "--host",
            "--model",
            "--effort",
            "--first-seen",
            "--last-seen",
            "--runs",
        ],
        run: instance,
    },
    Kind {
        name: "file",
        flags: &[],
        run: settings_file,
    },
];

fn bad(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg.into())
}

fn now() -> String {
    chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now())
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn time(raw: &str) -> io::Result<String> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|t| {
            t.to_utc()
                .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
        })
        .map_err(|_| bad(format!("expected RFC3339 time, got {raw}")))
}

fn number(raw: &str) -> io::Result<f64> {
    raw.parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n >= 0.)
        .ok_or_else(|| bad(format!("expected a non-negative number, got {raw}")))
}

/// Event kinds the replay does not index but `ledger build`, the reports and
/// the watchdog's caps read.
const OTHER_EVENTS: &[&str] = &["orch", "flag", "dispatch"];

/// Append one ledger event to the state dir's records, after the replay
/// accepts it. Returns the canonical line written.
pub fn append(root: &Path, mut event: Map<String, Value>) -> io::Result<String> {
    if !event.contains_key("ts") {
        event.insert("ts".into(), json!(now()));
    }
    let mut check = crate::ledger::Replay::default();
    let kind = event.get("event").and_then(Value::as_str).unwrap_or("");
    let read_elsewhere = OTHER_EVENTS.contains(&kind);
    // The replay only counts a kind it does not know, so a misspelt one would
    // be recorded and never read.
    if check.accept(event.clone()).is_none() || (check.finish().unknown > 0 && !read_elsewhere) {
        return Err(bad("not a ledger event the replay accepts"));
    }
    let line = crate::canonical::to_string(&Value::Object(event)).map_err(io::Error::other)?;
    let path = super::records_file(root);
    fs::create_dir_all(super::ledger_dir(root))?;
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(format!("{line}\n").as_bytes())?;
    drop(file);
    // The first record builds records.db (T1480): readers find it without
    // a separate build step. A failed build leaves the record in place.
    if !super::ledger_db(root).is_file() {
        let _ = crate::ledger::db::build(root);
    }
    Ok(line)
}

/// Where `record file NAME` lands, or None for a name Aeon does not take.
pub fn file_target(root: &Path, name: &str) -> Option<PathBuf> {
    if let Some(path) = super::recordable(root, name) {
        return Some(path);
    }
    let stem = name.strip_suffix(".json")?;
    let agent = stem.strip_suffix(".started").unwrap_or(stem);
    (!agent.is_empty()
        && agent
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
    .then(|| super::tasks(root).join(name))
}

/// Copy a settings or task file into the state dir. JSON is rewritten
/// canonically; Markdown is kept as text.
pub fn file(root: &Path, name: &str, source: &Path) -> io::Result<PathBuf> {
    let target = file_target(root, name).ok_or_else(|| bad(format!("{name}: {USAGE}")))?;
    let text = crate::bounded::read_text(source, crate::bounded::STATE_MAX)?;
    let body = if name.ends_with(".json") {
        let v: Value = serde_json::from_str(&text).map_err(|e| bad(format!("{name}: {e}")))?;
        crate::canonical::to_string_pretty(&v).map_err(io::Error::other)? + "\n"
    } else {
        text
    };
    fs::create_dir_all(target.parent().ok_or_else(|| bad("no parent"))?)?;
    let tmp = target.with_extension("tmp");
    fs::write(&tmp, body)?;
    fs::rename(&tmp, &target)?;
    Ok(target)
}

/// `record instance`: seed instances.db from recorded history (T1480).
fn instance(root: &Path, kind: &Kind, rest: &[String]) -> io::Result<String> {
    let mut flags = std::collections::BTreeMap::new();
    let mut it = rest.iter();
    while let Some(flag) = it.next() {
        if !kind.flags.contains(&flag.as_str()) {
            return Err(bad(format!("unexpected {flag}")));
        }
        let value = it.next().ok_or_else(|| bad(USAGE))?;
        if flags.insert(flag.as_str(), value.clone()).is_some() {
            return Err(bad(format!("{flag} given twice")));
        }
    }
    let mut take = |k: &str| flags.remove(k);
    let agent = take("--agent").ok_or_else(|| bad("missing --agent"))?;
    let client = take("--client").ok_or_else(|| bad("missing --client"))?;
    if agent.is_empty() || agent == "?" || client.is_empty() {
        return Err(bad("--agent and --client name an agent"));
    }
    let model = take("--model");
    let effort = take("--effort");
    if effort.is_some() && model.is_none() {
        return Err(bad("--effort needs --model"));
    }
    // The host as the observer would classify it (instances::host_of):
    // OpenRouter for an -OR agent or a vendor/model id, else by client.
    let routed = agent.ends_with("-OR")
        || model
            .as_deref()
            .is_some_and(|m| m.contains('/') || m.starts_with("openrouter"));
    let native = crate::Instance {
        agent: agent.clone(),
        client: client.clone(),
        ..Default::default()
    };
    let host = match take("--host") {
        Some(h) if h == "subscription" || h == "openrouter" => h,
        Some(h) => {
            return Err(bad(format!(
                "--host is subscription or openrouter, got {h}"
            )));
        }
        None if routed => "openrouter".into(),
        None => crate::instances::host_of(&native)
            .ok_or_else(|| bad(format!("{client}: give --host")))?
            .into(),
    };
    let first = take("--first-seen").map(|t| time(&t)).transpose()?;
    let last = take("--last-seen").map(|t| time(&t)).transpose()?;
    let (first_seen, last_seen) = match (first, last) {
        (Some(f), Some(l)) if f > l => return Err(bad("--first-seen is after --last-seen")),
        (Some(f), Some(l)) => (f, l),
        (Some(t), None) | (None, Some(t)) => (t.clone(), t),
        (None, None) => (now(), now()),
    };
    let runs = match take("--runs") {
        // Runs are counted per model and effort; alone they would be dropped.
        Some(_) if model.is_none() => return Err(bad("--runs needs --model")),
        Some(n) => n
            .parse::<i64>()
            .ok()
            .filter(|n| *n >= 0)
            .ok_or_else(|| bad(format!("expected a run count, got {n}")))?,
        None => 0,
    };
    let seed = crate::instances::Seed {
        agent,
        client,
        host,
        model,
        effort,
        first_seen,
        last_seen,
        runs,
    };
    crate::instances::Store::open(root)?.seed(&seed)?;
    Ok(format!(
        "{} {} {}",
        seed.agent,
        seed.host,
        seed.model.as_deref().unwrap_or("-")
    ))
}

/// `aeon record ...`.
pub fn execute(args: Vec<OsString>) -> io::Result<String> {
    let mut words = Vec::new();
    for a in args {
        words.push(a.into_string().map_err(|_| bad(USAGE))?);
    }
    let mut root = None;
    if let Some(i) = words.iter().position(|w| w == "--root") {
        if i + 1 >= words.len() {
            return Err(bad(USAGE));
        }
        root = Some(PathBuf::from(words.remove(i + 1)));
        words.remove(i);
    }
    let root = match root {
        Some(r) => r,
        None => super::root()?,
    };
    run(&root, &words)
}

pub fn run(root: &Path, words: &[String]) -> io::Result<String> {
    let (name, rest) = words.split_first().ok_or_else(|| bad(USAGE))?;
    let kind = KINDS
        .iter()
        .find(|k| k.name == name)
        .ok_or_else(|| bad(USAGE))?;
    (kind.run)(root, kind, rest)
}

/// `record file NAME PATH`.
fn settings_file(root: &Path, _: &Kind, rest: &[String]) -> io::Result<String> {
    match rest {
        [name, path] => Ok(file(root, name, Path::new(path))?.display().to_string()),
        _ => Err(bad(USAGE)),
    }
}

/// `record event JSON`.
fn event(root: &Path, _: &Kind, rest: &[String]) -> io::Result<String> {
    let [text] = rest else {
        return Err(bad(USAGE));
    };
    let v: Value = serde_json::from_str(text).map_err(|e| bad(e.to_string()))?;
    let Value::Object(map) = v else {
        return Err(bad(USAGE));
    };
    append(root, map)
}

/// `record probe` and `record balance`.
fn reading(root: &Path, kind: &Kind, rest: &[String]) -> io::Result<String> {
    let mut flags = Map::new();
    let mut it = rest.iter();
    while let Some(flag) = it.next() {
        if !kind.flags.contains(&flag.as_str()) {
            return Err(bad(format!("unexpected {flag}")));
        }
        let value = it.next().ok_or_else(|| bad(USAGE))?;
        let key = flag
            .strip_prefix("--")
            .ok_or_else(|| bad(USAGE))?
            .replace('-', "_");
        if flags.insert(key, json!(value)).is_some() {
            return Err(bad(format!("{flag} given twice")));
        }
    }
    let mut take = |k: &str| flags.remove(k).and_then(|v| v.as_str().map(str::to_owned));
    let agent = take("agent").ok_or_else(|| bad("missing --agent"))?;
    let mut event = Map::new();
    event.insert("event".into(), json!(kind.name));
    event.insert("agent".into(), json!(agent));
    event.insert("source".into(), json!("record"));
    let at = take("at")
        .map(|t| time(&t))
        .transpose()?
        .unwrap_or_else(now);
    event.insert("ts".into(), json!(at));
    if kind.name == "probe" {
        let window = take("window").ok_or_else(|| bad("missing --window"))?;
        if !matches!(window.as_str(), "5h" | "weekly" | "monthly") {
            return Err(bad("--window is 5h, weekly or monthly"));
        }
        let used = number(&take("used_pct").ok_or_else(|| bad("missing --used-pct"))?)?;
        if used > 100. {
            return Err(bad("--used-pct is at most 100"));
        }
        let reset = time(&take("resets_at").ok_or_else(|| bad("missing --resets-at"))?)?;
        event.insert("window".into(), json!(window));
        event.insert("used_pct".into(), json!(used));
        event.insert("resets_at".into(), json!(reset));
        event.insert("observed_at".into(), json!(at));
    } else {
        let usd = number(&take("usd_remaining").ok_or_else(|| bad("missing --usd-remaining"))?)?;
        event.insert("usd_remaining".into(), json!(usd));
        if let Some(note) = take("note") {
            event.insert("note".into(), json!(note));
        }
    }
    append(root, event)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aeon-record-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    fn words(w: &[&str]) -> Vec<String> {
        w.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn probe_and_balance_append_canonical_lines_to_the_records() {
        let d = temp("lines");
        run(
            &d,
            &words(&[
                "probe",
                "--agent",
                "Claude",
                "--window",
                "weekly",
                "--used-pct",
                "38",
                "--resets-at",
                "2026-12-21T00:00:00-08:00",
                "--at",
                "2026-12-20T04:00:00Z",
            ]),
        )
        .unwrap();
        run(
            &d,
            &words(&[
                "balance",
                "--agent",
                "DeepSeek",
                "--usd-remaining",
                "4.5",
                "--note",
                "opening",
                "--at",
                "2026-12-20T05:00:00Z",
            ]),
        )
        .unwrap();
        let text = fs::read_to_string(crate::store::records_file(&d)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        for l in &lines {
            let v: Value = serde_json::from_str(l).unwrap();
            assert_eq!(*l, crate::canonical::to_string(&v).unwrap());
        }
        let probe: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(probe["resets_at"], "2026-12-21T08:00:00Z");
        assert_eq!(probe["source"], "record");
        let (ledger, files) = crate::history::storage::read_ledger(&d).unwrap();
        assert_eq!((files, ledger.malformed), (1, 0));
        // The first record also builds records.db, with this machine's own readings.
        let recorded =
            |p: &&crate::ledger::Pool| p.resets_at.as_deref() == Some("2026-12-21T08:00:00Z");
        assert_eq!(ledger.probes.keys().filter(recorded).count(), 1);
        assert_eq!(ledger.balances["DeepSeek"].len(), 1);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn bad_records_write_nothing() {
        let d = temp("bad");
        for bad in [
            &[
                "probe",
                "--agent",
                "Claude",
                "--window",
                "daily",
                "--used-pct",
                "1",
                "--resets-at",
                "2026-12-21T00:00:00Z",
            ][..],
            &[
                "probe",
                "--agent",
                "Claude",
                "--window",
                "weekly",
                "--used-pct",
                "101",
                "--resets-at",
                "2026-12-21T00:00:00Z",
            ],
            &[
                "probe",
                "--agent",
                "Claude",
                "--window",
                "weekly",
                "--used-pct",
                "1",
            ],
            &["balance", "--agent", "X", "--usd-remaining", "-1"],
            &[
                "balance",
                "--agent",
                "X",
                "--usd-remaining",
                "1",
                "--colour",
                "red",
            ],
            &["event", r#"{"event":"verdict","run_id":"r"}"#],
            &["event", "[1]"],
            &["nothing"],
        ] {
            assert!(run(&d, &words(bad)).is_err(), "{bad:?}");
        }
        assert!(!d.exists());
        run(
            &d,
            &words(&[
                "event",
                r#"{"event":"verdict","run_id":"r","verdict":"pass"}"#,
            ]),
        )
        .unwrap();
        assert!(crate::store::records_file(&d).is_file());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn the_first_record_builds_records_db_when_missing() {
        let root = temp("autobuild");
        let db = crate::store::ledger_db(&root);
        let probe = |at: &str| {
            words(&[
                "probe",
                "--agent",
                "Codex",
                "--window",
                "weekly",
                "--used-pct",
                "10",
                "--resets-at",
                "2026-12-21T00:00:00Z",
                "--at",
                at,
            ])
        };
        run(&root, &probe("2026-12-17T11:00:00Z")).unwrap();
        assert!(db.is_file());
        let count = || {
            rusqlite::Connection::open(&db)
                .unwrap()
                .query_row(
                    "SELECT (SELECT count(*) FROM src) + (SELECT count(*) FROM skip)",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap()
        };
        assert_eq!(count(), 1);
        // Present: later records do not rebuild it on every append.
        run(&root, &probe("2026-12-17T12:00:00Z")).unwrap();
        assert_eq!(count(), 1);
        fs::remove_file(&db).unwrap();
        run(&root, &probe("2026-12-17T13:00:00Z")).unwrap();
        assert_eq!(count(), 3);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn record_instance_seeds_the_instance_store() {
        let root = temp("instance");
        let out = run(
            &root,
            &words(&[
                "instance",
                "--agent",
                "GLM-OR",
                "--client",
                "aider",
                "--model",
                "z-ai/glm",
                "--effort",
                "none",
                "--first-seen",
                "2026-12-01T00:00:00Z",
                "--last-seen",
                "2026-12-02T00:00:00Z",
                "--runs",
                "3",
            ]),
        )
        .unwrap();
        assert_eq!(out, "GLM-OR openrouter z-ai/glm");
        run(
            &root,
            &words(&[
                "instance",
                "--agent",
                "Grok",
                "--client",
                "grok",
                "--last-seen",
                "2026-12-03T00:00:00Z",
            ]),
        )
        .unwrap();
        let store = crate::instances::Store::open(&root).unwrap();
        let agents = store.agents().unwrap();
        assert_eq!(
            agents
                .iter()
                .map(|a| (a.name.as_str(), a.host.as_str(), a.first_seen.as_str()))
                .collect::<Vec<_>>(),
            [
                ("GLM-OR", "openrouter", "2026-12-01T00:00:00Z"),
                ("Grok", "subscription", "2026-12-03T00:00:00Z")
            ]
        );
        assert_eq!(
            store.pairs("GLM-OR").unwrap(),
            [("z-ai/glm".into(), "none".into(), 3)]
        );
        assert!(store.live().unwrap().is_empty());
        for bad in [
            &["instance", "--agent", "X"][..],
            &["instance", "--agent", "mytool", "--client", "mytool"],
            &[
                "instance", "--agent", "A", "--client", "claude", "--effort", "low",
            ],
            &[
                "instance", "--agent", "A", "--client", "claude", "--host", "moon",
            ],
            &[
                "instance", "--agent", "A", "--client", "claude", "--runs", "3",
            ],
            &[
                "instance", "--agent", "A", "--client", "claude", "--model", "m", "--runs", "-1",
            ],
            &[
                "instance",
                "--agent",
                "A",
                "--client",
                "claude",
                "--first-seen",
                "2026-12-02T00:00:00Z",
                "--last-seen",
                "2026-12-01T00:00:00Z",
            ],
        ] {
            assert!(run(&root, &words(bad)).is_err(), "{bad:?}");
        }
        drop(store);
        assert_eq!(
            crate::instances::Store::open(&root)
                .unwrap()
                .agents()
                .unwrap()
                .len(),
            2
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn files_land_in_the_state_dir_only() {
        let d = temp("files");
        let src = temp("files-src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("m.json"), r#"{"b":1,"a":{"d":2,"c":3}}"#).unwrap();
        let target = file(&d, "models.json", &src.join("m.json")).unwrap();
        assert_eq!(target, crate::store::config(&d, "models.json"));
        let text = fs::read_to_string(&target).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(text, crate::canonical::to_string_pretty(&v).unwrap() + "\n");
        assert_eq!(
            file(&d, "Codex.started.json", &src.join("m.json")).unwrap(),
            crate::store::tasks(&d).join("Codex.started.json")
        );
        for name in ["../x.json", "a/b.json", "x.txt", ".json", "plans.txt"] {
            assert!(file_target(&d, name).is_none(), "{name}");
        }
        fs::remove_dir_all(&d).unwrap();
        fs::remove_dir_all(&src).unwrap();
    }

    #[test]
    fn a_misspelt_event_kind_is_refused_and_not_recorded() {
        let d = temp("kinds");
        for kind in ["bogus", "ends", "Start"] {
            let line = json!({"event": kind, "run_id": "r"}).to_string();
            let err = run(&d, &words(&["event", &line])).unwrap_err();
            assert!(err.to_string().contains("not a ledger event"), "{err}");
        }
        assert!(!crate::store::records_file(&d).exists());
        // Kinds the ledger build and the reports read stay recordable.
        for kind in ["orch", "flag", "dispatch", "task-end"] {
            let line = json!({"event": kind, "run_id": "r"}).to_string();
            run(&d, &words(&["event", &line])).unwrap();
        }
        fs::remove_dir_all(&d).unwrap();
    }
}
