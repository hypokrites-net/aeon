// SPDX-License-Identifier: BSD-3-Clause
//! `aeon record ...`: how usage, cost, verdicts, quota readings and
//! settings reach Aeon's own state dir. Every line written is canonical JSON.
use crate::{wrong_line, wrong_words};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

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
        name: "statusline",
        flags: &[],
        run: |root, _, rest| match rest {
            [] => Ok(super::statusline::run(root)),
            _ => Err(wrong_line()),
        },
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
        name: "created",
        flags: &[
            "--run-id",
            "--orchestrator",
            "--for",
            "--task",
            "--agent",
            "--model",
        ],
        run: created,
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

/// A time with its zone, as the records have it.
pub(crate) fn time(raw: &str) -> io::Result<String> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|t| crate::clock::exact(t.to_utc()))
        .map_err(|_| wrong_words(format!("expected RFC3339 time, got {raw}")))
}

fn number(raw: &str) -> io::Result<f64> {
    raw.parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n >= 0.)
        .ok_or_else(|| wrong_words(format!("expected a non-negative number, got {raw}")))
}

/// Event kinds the replay does not index but `ledger build`, the reports and
/// the watchdog's caps read.
const OTHER_EVENTS: &[&str] = &["orch", "flag", "dispatch"];

/// Append one ledger event to the state dir's records, after the replay
/// accepts it. Returns the event as canonical JSON; the line in the file also
/// has its place in the chain ([`crate::chain`]).
pub fn append(root: &Path, event: Map<String, Value>) -> io::Result<String> {
    append_signed(root, event, None)
}

/// [`append`] with the machine's signature of the record in its place.
pub(crate) fn append_signed(
    root: &Path,
    event: Map<String, Value>,
    machine: Option<&crate::identity::Machine>,
) -> io::Result<String> {
    let line = add(root, event, machine)?;
    // The first record builds records.db: readers find it without
    // a separate build step. A failed build leaves the record in place.
    if !crate::ledger::source::has_db(root) {
        let _ = crate::ledger::db::build(root);
    }
    Ok(line)
}

/// [`append_signed`] without the build, for a caller that has no time for it.
pub(super) fn add(
    root: &Path,
    mut event: Map<String, Value>,
    machine: Option<&crate::identity::Machine>,
) -> io::Result<String> {
    if !event.contains_key("ts") {
        event.insert(
            "ts".into(),
            json!(crate::clock::seconds(crate::clock::now())),
        );
    }
    if event.get("event").is_some_and(|e| e == "end") {
        crate::run::record::complete(&mut event);
    }
    let mut check = crate::ledger::Replay::default();
    let kind = event.get("event").and_then(Value::as_str).unwrap_or("");
    let read_elsewhere = OTHER_EVENTS.contains(&kind);
    // The replay only counts a kind it does not know, so a misspelt one would
    // be recorded and never read.
    if check.accept(event.clone()).is_none() || (check.finish().unknown > 0 && !read_elsewhere) {
        return Err(bad("not a ledger event the replay accepts"));
    }
    // It may come from anywhere, and a mark names nobody.
    for key in [crate::tools::OS, crate::tools::ACCOUNT] {
        if event
            .get(key)
            .is_some_and(|v| !crate::tools::allowed(key, v))
        {
            return Err(bad(format!(
                "{key} is a mark or a nickname, as aeon tools shows it"
            )));
        }
    }
    let reading = kind == "probe";
    let mut last = reading
        .then(|| super::readings::Last::open(root, &event))
        .flatten();
    if last.as_mut().is_some_and(|last| last.repeats(&mut event)) {
        event.insert("recorded".into(), json!(false));
        return crate::canonical::to_string(&event).map_err(io::Error::other);
    }
    crate::chain::strip(&mut event);
    let line = crate::canonical::to_string(&event).map_err(io::Error::other)?;
    let log = crate::chain::Log::Records;
    match machine {
        Some(machine) => crate::chain::append_signed(root, log, event, &|t| machine.sign(t))?,
        None => crate::chain::append(root, log, event)?,
    }
    if let Some(last) = last {
        last.written();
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
    let target = file_target(root, name).ok_or_else(|| bad(format!("{name}: record file takes plans.md, models.json, off.json, capabilities.json, effort-features.json, projects, market-prices.json, notes.md, AGENT.json and AGENT.started.json")))?;
    let text = crate::bounded::read_text(source, crate::bounded::STATE_MAX)?;
    let body = if name.ends_with(".json") {
        let v: Value = serde_json::from_str(&text).map_err(|e| bad(format!("{name}: {e}")))?;
        crate::canonical::to_string_pretty(&v).map_err(io::Error::other)? + "\n"
    } else if name == crate::protocol::project::FILE {
        crate::protocol::project::List::parse(&text).map_err(|e| bad(format!("{name}: {e}")))?;
        text
    } else {
        text
    };
    crate::files::replace(&target, body.as_bytes())?;
    Ok(target)
}

/// The flags of `kind` with their values, by the names of a record's fields:
/// `--run-id` is `run_id`.
fn flags(kind: &Kind, rest: &[String]) -> io::Result<BTreeMap<String, String>> {
    let mut flags = BTreeMap::new();
    let mut it = rest.iter();
    while let Some(flag) = it.next() {
        if !kind.flags.contains(&flag.as_str()) {
            return Err(wrong_words(format!("unexpected {flag}")));
        }
        let value = it.next().ok_or_else(wrong_line)?;
        let key = flag.trim_start_matches("--").replace('-', "_");
        if flags.insert(key, value.clone()).is_some() {
            return Err(wrong_words(format!("{flag} given twice")));
        }
    }
    Ok(flags)
}

/// `record instance`: seed instances.db from recorded history.
fn instance(root: &Path, kind: &Kind, rest: &[String]) -> io::Result<String> {
    let mut flags = flags(kind, rest)?;
    let mut take = |k: &str| flags.remove(k);
    let agent = take("agent").ok_or_else(|| wrong_words("missing --agent"))?;
    let client = take("client").ok_or_else(|| wrong_words("missing --client"))?;
    if agent.is_empty() || agent == "?" || client.is_empty() {
        return Err(wrong_words("--agent and --client name an agent"));
    }
    let model = take("model");
    let effort = take("effort");
    if effort.is_some() && model.is_none() {
        return Err(wrong_words("--effort needs --model"));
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
    let host = match take("host") {
        Some(h) if h == "subscription" || h == "openrouter" => h,
        Some(h) => {
            return Err(bad(format!(
                "--host is subscription or openrouter, got {h}"
            )));
        }
        None if routed => "openrouter".into(),
        None => crate::instances::host_of(&native)
            .ok_or_else(|| wrong_words(format!("{client}: give --host")))?
            .into(),
    };
    let first = take("first_seen").map(|t| time(&t)).transpose()?;
    let last = take("last_seen").map(|t| time(&t)).transpose()?;
    let (first_seen, last_seen) = match (first, last) {
        (Some(f), Some(l)) if f > l => {
            return Err(wrong_words("--first-seen is after --last-seen"));
        }
        (Some(f), Some(l)) => (f, l),
        (Some(t), None) | (None, Some(t)) => (t.clone(), t),
        (None, None) => (
            crate::clock::seconds(crate::clock::now()),
            crate::clock::seconds(crate::clock::now()),
        ),
    };
    let runs = match take("runs") {
        // Runs are counted per model and effort; alone they would be dropped.
        Some(_) if model.is_none() => return Err(wrong_words("--runs needs --model")),
        Some(n) => n
            .parse::<i64>()
            .ok()
            .filter(|n| *n >= 0)
            .ok_or_else(|| wrong_words(format!("expected a run count, got {n}")))?,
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
        words.push(a.into_string().map_err(|_| wrong_line())?);
    }
    let mut root = None;
    if let Some(i) = words.iter().position(|w| w == "--root") {
        if i + 1 >= words.len() {
            return Err(wrong_line());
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
    let (name, rest) = words.split_first().ok_or_else(wrong_line)?;
    let kind = KINDS
        .iter()
        .find(|k| k.name == name)
        .ok_or_else(wrong_line)?;
    (kind.run)(root, kind, rest)
}

/// `record created`: for an orchestrator that starts its runs without Aeon.
fn created(root: &Path, kind: &Kind, rest: &[String]) -> io::Result<String> {
    let mut fields = flags(kind, rest)?;
    let name = fields.remove("orchestrator");
    let name = name.ok_or_else(|| wrong_words("missing --orchestrator"))?;
    let run = fields.get("run_id").cloned();
    let run = run.ok_or_else(|| wrong_words("missing --run-id"))?;
    let keys = crate::sign::system(root);
    crate::identity::created(root, &*keys, &name, json!(fields)).map_err(io::Error::other)?;
    Ok(format!("{run} is a task of {name}"))
}

/// `record file NAME PATH`.
fn settings_file(root: &Path, _: &Kind, rest: &[String]) -> io::Result<String> {
    match rest {
        [name, path] => Ok(file(root, name, Path::new(path))?.display().to_string()),
        _ => Err(wrong_line()),
    }
}

/// `record event JSON`.
fn event(root: &Path, _: &Kind, rest: &[String]) -> io::Result<String> {
    let [text] = rest else {
        return Err(wrong_line());
    };
    let v: Value = serde_json::from_str(text).map_err(|e| bad(e.to_string()))?;
    let Value::Object(mut map) = v else {
        return Err(bad("an event is a JSON object"));
    };
    if map.get("event").is_some_and(|v| v == "flag")
        && ["reason", "by", "flag_id", "evidence", "fix", "status"]
            .iter()
            .any(|k| map.contains_key(*k))
    {
        map.remove("event");
        map.insert("dry_run".into(), json!(false));
        return crate::strike::program(root, "flag", map).map(|doc| crate::canonical::text(&doc));
    }
    if [crate::strike::STRIKE, crate::strike::UNDO]
        .iter()
        .any(|kind| map.get("event").is_some_and(|e| e == kind))
    {
        // That one checks the run ID and brings the costs up to date.
        return Err(bad("use aeon strike to leave a run out or let it count"));
    }
    if map
        .get(crate::host::ID)
        .is_some_and(|h| !crate::host::whole(h))
    {
        return Err(bad("host_id is ID#REVISION, as aeon host list shows it"));
    }
    use crate::host::EVENT as HOST;
    use crate::identity::keyring::EVENT as KEYRING;
    use crate::identity::{CREATED, DISPUTE, IDENTITY};
    use crate::tools::EVENT as TOOL;
    if let Some(kind) = [IDENTITY, CREATED, DISPUTE, HOST, KEYRING, TOOL]
        .iter()
        .find(|kind| map.get("event").is_some_and(|e| e == *kind))
    {
        return Err(bad(match *kind {
            IDENTITY => "use aeon identity",
            CREATED => "use aeon record created",
            HOST => "use aeon host",
            TOOL => "use aeon scan",
            KEYRING => "use aeon identity keyring",
            _ => "use aeon dispute",
        }));
    }
    // It would get around who may set one.
    if map.get("event").is_some_and(|e| e == crate::target::EVENT) {
        return Err(bad("use aeon target or aeon apply"));
    }
    append(root, map)
}

/// `record probe` and `record balance`.
fn reading(root: &Path, kind: &Kind, rest: &[String]) -> io::Result<String> {
    let mut flags = flags(kind, rest)?;
    let mut take = |k: &str| flags.remove(k);
    let agent = take("agent").ok_or_else(|| wrong_words("missing --agent"))?;
    let mut event = Map::new();
    event.insert("event".into(), json!(kind.name));
    event.insert("agent".into(), json!(agent));
    event.insert("source".into(), json!("record"));
    let at = take("at")
        .map(|t| time(&t))
        .transpose()?
        .unwrap_or_else(|| crate::clock::seconds(crate::clock::now()));
    event.insert("ts".into(), json!(at));
    if kind.name == "probe" {
        let window = take("window").ok_or_else(|| wrong_words("missing --window"))?;
        if !matches!(window.as_str(), "5h" | "weekly" | "monthly") {
            return Err(wrong_words("--window is 5h, weekly or monthly"));
        }
        let used = number(&take("used_pct").ok_or_else(|| wrong_words("missing --used-pct"))?)?;
        if used > 100. {
            return Err(wrong_words("--used-pct is at most 100"));
        }
        let reset = time(&take("resets_at").ok_or_else(|| wrong_words("missing --resets-at"))?)?;
        event.insert("window".into(), json!(window));
        event.insert("used_pct".into(), json!(used));
        event.insert("resets_at".into(), json!(reset));
        event.insert("observed_at".into(), json!(at));
    } else {
        let usd =
            number(&take("usd_remaining").ok_or_else(|| wrong_words("missing --usd-remaining"))?)?;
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
    use std::fs;

    fn temp(name: &str) -> crate::scratch::Scratch {
        crate::scratch::test_dir(&format!("record-{name}"))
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
        // The chain's own first record stands before them.
        let lines: Vec<&str> = text.lines().skip(1).collect();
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
        assert_eq!(ledger.balances["DeepSeek-OR"].len(), 1);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn bad_records_write_nothing() {
        let dir = temp("bad");
        let d = dir.join("state");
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
        let why = run(&d, &words(&["event", "[1]"])).unwrap_err().to_string();
        assert_eq!(why, "an event is a JSON object");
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
        let probe = |at: &str, used: &str| {
            words(&[
                "probe",
                "--agent",
                "Codex",
                "--window",
                "weekly",
                "--used-pct",
                used,
                "--resets-at",
                "2026-12-21T00:00:00Z",
                "--at",
                at,
            ])
        };
        run(&root, &probe("2026-12-17T11:00:00Z", "10")).unwrap();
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
        // The record, and the one that begins the chain.
        assert_eq!(count(), 2);
        // Present: later records do not rebuild it on every append.
        run(&root, &probe("2026-12-17T12:00:00Z", "11")).unwrap();
        assert_eq!(count(), 2);
        fs::remove_file(&db).unwrap();
        run(&root, &probe("2026-12-17T13:00:00Z", "12")).unwrap();
        assert_eq!(count(), 4);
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
        // A list of projects with a name that is none is not taken.
        fs::write(src.join("p"), "Website\na/b\n").unwrap();
        let err = file(&d, "projects", &src.join("p")).unwrap_err();
        assert!(err.to_string().contains("projects: line 2"), "{err}");
        assert!(!crate::store::config(&d, "projects").exists());
        fs::write(src.join("p"), "Website\n").unwrap();
        file(&d, "projects", &src.join("p")).unwrap();
        let known = |task| crate::protocol::project::check_id(task, &d);
        assert!(known("T1::website").is_ok() && known("T1::Shop").is_err());
        fs::remove_dir_all(&d).unwrap();
        fs::remove_dir_all(&src).unwrap();
    }

    #[test]
    fn an_end_with_its_output_gets_a_cause_and_loses_its_secrets() {
        let s = temp("cause");
        let end =
            json!({"event":"end","run_id":"r","exit":1,"stderr_tail":"TOKEN=abc\nerror code: 429"});
        let line = run(&s, &words(&["event", &end.to_string()])).unwrap();
        let kept: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(kept["cause"], "limit");
        let file = fs::read_to_string(crate::store::records_file(&s)).unwrap();
        assert!(
            file.contains("\"cause\":\"limit\"") && !file.contains("TOKEN=abc"),
            "{file}"
        );
    }

    #[test]
    fn a_strike_is_written_by_its_own_command_only() {
        let s = crate::scratch::test_dir("record-strike");
        for kind in [crate::strike::STRIKE, crate::strike::UNDO] {
            let event = json!({"event": kind, "run_id": "nobody", "reason": "x"}).to_string();
            let err = run(&s, &words(&["event", &event])).unwrap_err();
            assert!(err.to_string().contains("aeon strike"), "{err}");
        }
        assert!(!crate::store::records_file(&s).exists());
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
