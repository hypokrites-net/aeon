// SPDX-License-Identifier: BSD-3-Clause
//! The tools that read files under ROOT through the module behind each CLI
//! command; nothing here writes, starts a process or uses the network.
use crate::{bench, history::storage, market, profile, run::condition, run::evaluate};
use chrono::DateTime;
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, fs, path::Path};

type Args = Map<String, Value>;

fn arg<'a>(args: &'a Args, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// Use the CLI's latest readings without scanning the server user's home.
pub fn quota(root: &Path, args: &Args) -> Value {
    let mut rows = crate::ledger::quota::read(root);
    if let Some(agent) = arg(args, "agent") {
        rows.retain(|row| same(&row.agent, agent));
    }
    json!(rows)
}

/// The rows of `aeon runs --json --root ROOT/logs`.
pub fn run_rows(root: &Path) -> Result<Vec<Value>, String> {
    let machine = condition::machine().ok();
    rows_on(root, machine.as_ref())
}

fn rows_on(root: &Path, machine: Option<&condition::Machine>) -> Result<Vec<Value>, String> {
    let logs = root.join("logs");
    let mut notes = evaluate::Notes::default();
    let found = match logs.is_dir() {
        true => evaluate::log_dirs(&logs, &mut notes),
        false => Ok(Default::default()),
    };
    // The CLI also appends flags.jsonl. Only inspect the runs here.
    let row = |dir: &Path| evaluate::inspect(dir, |_| {});
    found
        .and_then(|dirs| evaluate::rows(dirs, root, machine, &mut notes, row))
        .map_err(|e| e.to_string())
}

pub fn bench_results(root: &Path) -> Result<Value, String> {
    let report = bench::execute(vec![
        "report".into(),
        "--json".into(),
        "--root".into(),
        crate::store::bench(root).into_os_string(),
    ])
    .map_err(|e| e.to_string())?;
    let mut latest = BTreeMap::new();
    for row in report.as_array().ok_or("expected bench report rows")? {
        let agent = row["agent"].as_str().ok_or("missing bench agent")?;
        let current = latest.entry(agent).or_insert(row);
        // A pass that was struck never hides an earlier one that counts.
        let order = |r: &Value| (r["measured"] != false, r["last_run"].as_u64());
        if order(row) > order(current) {
            *current = row;
        }
    }
    Ok(Value::Array(latest.into_values().cloned().collect()))
}

/// Live state: every run under ROOT/logs that is running, quiet or stalled,
/// grouped by agent, with state counts over all runs seen.
pub fn agent_status(root: &Path, args: &Args) -> Result<Value, String> {
    Ok(status_of(run_rows(root)?, args))
}

fn status_of(rows: Vec<Value>, args: &Args) -> Value {
    let want = arg(args, "agent");
    let mut agents: BTreeMap<String, Value> = BTreeMap::new();
    for row in rows {
        let agent = row["agent"].as_str().unwrap_or("").to_owned();
        if want.is_some_and(|w| !same(w, &agent)) {
            continue;
        }
        let state = row["state"].as_str().unwrap_or("unknown").to_owned();
        let entry = agents
            .entry(agent)
            .or_insert_with(|| json!({"states": {}, "active": []}));
        let n = entry["states"][&state].as_u64().unwrap_or(0);
        entry["states"][&state] = json!(n + 1);
        if matches!(state.as_str(), "running" | "quiet" | "stalled") {
            entry["active"].as_array_mut().unwrap().push(row);
        }
    }
    json!({"agents": agents})
}

/// Ledger run records (ROOT/records/*.jsonl), filtered by agent, task and
/// since (RFC 3339, compared with the run's earliest timestamp).
pub fn agent_runs(root: &Path, args: &Args) -> Result<Value, String> {
    let since = match arg(args, "since") {
        Some(s) => Some(DateTime::parse_from_rfc3339(s).map_err(|e| format!("since: {e}"))?),
        None => None,
    };
    let (ledger, _) = storage::read_ledger(root).map_err(|e| e.to_string())?;
    let mut runs = Vec::new();
    // A run that does not count is still shown, with why.
    let struck = ledger.struck.iter().filter_map(|(id, row)| {
        let stages = row["stages"].as_object()?;
        Some((id, stages, Some(&row["strike"])))
    });
    let counted = ledger.runs.iter().map(|(id, stages)| (id, stages, None));
    let mut all: Vec<_> = counted.chain(struck).collect();
    all.sort_by_key(|(id, ..)| *id);
    for (id, stages, strike) in all {
        let field = |k: &str| {
            stages
                .values()
                .find_map(|s| s.get(k).and_then(Value::as_str))
        };
        let agent = field("agent").unwrap_or("");
        let task = field("task").unwrap_or("");
        let ts = stages
            .values()
            .filter_map(|s| s.get("ts").and_then(Value::as_str))
            .filter_map(|t| DateTime::parse_from_rfc3339(t).ok())
            .min();
        if arg(args, "agent").is_some_and(|w| !same(w, agent))
            || arg(args, "task").is_some_and(|w| w != task)
            || since.is_some_and(|s| ts.is_none_or(|t| t < s))
        {
            continue;
        }
        let mut run = json!({
            "run_id": id, "agent": agent, "task": task,
            "ts": ts.map(|t| t.to_rfc3339()), "stages": stages,
        });
        if let Some(strike) = strike {
            run["struck"] = strike.clone();
        }
        runs.push(run);
    }
    Ok(json!({"runs": runs}))
}

/// Recorded task rows: the state dir's tasks/<Agent>.json (queued),
/// <Agent>.started.json (started), with a <Agent>.<task>.pid file marking a
/// started row as running. A row that is not an object is left out and named
/// under `skipped` (file, 1-based row), as is a file that is not a JSON list
/// (file, error); the key is absent when all files and rows are good.
pub fn queues(root: &Path, args: &Args) -> Result<Value, String> {
    if let Some(s) = arg(args, "state")
        && !matches!(s, "queued" | "started" | "running")
    {
        return Err(format!("state: {s} is not queued, started or running"));
    }
    let dir = crate::store::tasks(root);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Ok(json!({"rows": []}));
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .collect();
    names.sort();
    let mut rows = Vec::new();
    let mut skipped = Vec::new();
    for name in &names {
        let Some(stem) = name.strip_suffix(".json") else {
            continue;
        };
        let (agent, started) = match stem.strip_suffix(".started") {
            Some(a) => (a, true),
            None if stem.contains('.') => continue,
            None => (stem, false),
        };
        if matches!(agent, "needs" | "plan") {
            continue;
        }
        if arg(args, "agent").is_some_and(|w| !same(w, agent)) {
            continue;
        }
        let path = dir.join(name);
        let text = crate::bounded::read_text(&path, crate::bounded::STATE_MAX)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let list: Vec<Value> = match serde_json::from_str(&text) {
            Ok(list) => list,
            Err(e) => {
                skipped.push(json!({"file": name, "error": e.to_string()}));
                continue;
            }
        };
        for (index, mut row) in list.into_iter().enumerate() {
            if !row.is_object() {
                skipped.push(json!({"file": name, "row": index + 1}));
                continue;
            }
            let task = row["task"].as_str().unwrap_or("").to_owned();
            let pid = started
                .then(|| {
                    crate::bounded::read_text(&dir.join(format!("{agent}.{task}.pid")), 4096).ok()
                })
                .flatten()
                .and_then(|p| p.trim().parse::<u64>().ok());
            let state = match (started, pid) {
                (false, _) => "queued",
                (true, Some(_)) => "running",
                (true, None) => "started",
            };
            if arg(args, "state").is_some_and(|w| w != state) {
                continue;
            }
            row["queue"] = json!(agent);
            row["state"] = json!(state);
            if let Some(pid) = pid {
                row["pid"] = json!(pid);
            }
            rows.push(row);
        }
    }
    let mut found = json!({"rows": rows});
    if !skipped.is_empty() {
        found["skipped"] = json!(skipped);
    }
    Ok(found)
}

/// The document of `aeon profile [--agent X] --root ROOT --json`.
pub fn profile(root: &Path, args: &Args) -> Result<Value, String> {
    let inp = profile::Inputs {
        ledger: crate::store::ledger_dir(root),
        benchmarks: crate::store::benchmarks(root),
    };
    profile::build(&inp, arg(args, "agent")).map_err(|e| e.to_string())
}

/// The market basket and each source's fetched date, from
/// `aeon market show --json --root ROOT/market` (never refreshes).
pub fn market(root: &Path) -> Result<Value, String> {
    let dir = crate::store::market_dir(root);
    let text = market::execute(vec![
        "show".into(),
        "--json".into(),
        "--root".into(),
        dir.clone().into_os_string(),
    ])
    .map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    // A refresh fetches every source on the snapshot's date; the basket
    // carries its own as-of and review dates.
    let sources: Map<String, Value> = v["sources"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            Some((
                s["source"].as_str()?.to_owned(),
                json!({"url": s["url"], "accepted": s["accepted"], "flags": s["flags"], "fetched": v["date"]}),
            ))
        })
        .collect();
    Ok(json!({
        "date": v["date"],
        "standard_price_per_task": v["standard_price_per_task"],
        "basket": v.get("basket").cloned().unwrap_or(Value::Null),
        "sources": sources,
    }))
}

pub(super) fn feedback(
    root: &Path,
    name: &str,
    args: serde_json::Map<String, Value>,
) -> Result<Value, String> {
    crate::strike::program(root, name.trim_end_matches("_runs"), args).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(crate::scratch::Scratch);

    impl Fixture {
        fn new(name: &str) -> Self {
            Self(crate::scratch::test_dir(&format!("mcp-tools-{name}")))
        }

        fn write(&self, name: &str, contents: impl AsRef<[u8]>) {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
    }

    fn args(value: Value) -> Args {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn empty_root() {
        let root = Fixture::new("empty");
        let empty = Args::new();
        assert_eq!(quota(&root.0, &empty), json!([]));
        assert!(run_rows(&root.0).unwrap().is_empty());
        assert_eq!(bench_results(&root.0).unwrap(), json!([]));
        assert_eq!(
            agent_status(&root.0, &empty).unwrap(),
            json!({"agents": {}})
        );
        assert_eq!(agent_runs(&root.0, &empty).unwrap(), json!({"runs": []}));
        assert_eq!(queues(&root.0, &empty).unwrap(), json!({"rows": []}));
        assert_eq!(profile(&root.0, &empty).unwrap()["profiles"], json!([]));
        assert!(market(&root.0).unwrap_err().contains("prices.json"));
    }

    #[test]
    fn quota_keeps_zero_and_full_readings_and_ignores_non_string_filter() {
        let root = Fixture::new("quota");
        root.write("records.db", "invalid SQLite data");
        assert_eq!(quota(&root.0, &Args::new()), json!([]));
        fs::remove_file(root.0.join("records.db")).unwrap();
        let db = rusqlite::Connection::open(root.0.join("records.db")).unwrap();
        db.execute_batch(crate::ledger::db::SCHEMA).unwrap();
        db.execute_batch(
            "INSERT INTO quota VALUES
            ('Alpha','daily','2026-12-18T01:00:00Z',0,NULL,'local'),
            ('Beta','weekly','2026-12-18T02:00:00Z',100,NULL,'local')",
        )
        .unwrap();
        let all = quota(&root.0, &args(json!({"agent": false})));
        assert_eq!(all.as_array().unwrap().len(), 2);
        assert_eq!(all[0]["used_pct"], 0.0);
        assert_eq!(all[1]["used_pct"], 100.0);
        for (name, index) in [("aLPHA", 0), ("bETA", 1)] {
            assert_eq!(
                quota(&root.0, &args(json!({"agent": name}))),
                json!([all[index]])
            );
        }
        assert_eq!(quota(&root.0, &args(json!({"agent": ""}))), json!([]));
    }

    #[test]
    fn log_rows_and_status_ignore_invalid_lines_and_empty_logs() {
        let root = Fixture::new("logs");
        root.write("logs/empty/actions.jsonl", "invalid JSON\n");
        for (id, agent, exit) in [
            ("one", "Alpha", 0),
            ("two", "Alpha", 1),
            ("three", "Beta", 0),
        ] {
            root.write(
                &format!("logs/{id}/actions.jsonl"),
                format!(
                    "bad line\n{}\n{}\n",
                    json!({"schema":1,"run_id":id,"type":"start","ts":"2026-01-01T00:00:00Z","agent":agent}),
                    json!({"schema":1,"run_id":id,"type":"end","exit_code":exit,"duration_ms":1000}),
                ),
            );
        }
        let rows = run_rows(&root.0).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows.iter().filter(|row| row["agent"] == "Alpha").count(), 2);
        assert_eq!(rows.iter().filter(|row| row["agent"] == "Beta").count(), 1);
        let all = agent_status(&root.0, &args(json!({"agent": []}))).unwrap();
        for (name, filter, count) in [("Alpha", "ALPHA", 2), ("Beta", "beta", 1)] {
            let entry = &all["agents"][name];
            let total: u64 = entry["states"]
                .as_object()
                .unwrap()
                .values()
                .map(|v| v.as_u64().unwrap())
                .sum();
            assert_eq!(total, count);
            assert_eq!(entry["active"], json!([]));
            assert_eq!(
                agent_status(&root.0, &args(json!({"agent":filter}))).unwrap(),
                json!({"agents":{(name):entry}})
            );
        }
    }

    #[test]
    fn agent_runs_since_includes_equal_instants_and_uses_earliest_valid_stage() {
        let root = Fixture::new("ledger");
        root.write("records/events.jsonl", concat!(
            "broken line\n",
            "{\"event\":\"start\",\"run_id\":\"a\",\"agent\":\"Alpha\",\"task\":\"T1\",\"ts\":\"2026-01-01T01:00:00+01:00\"}\n",
            "{\"event\":\"end\",\"run_id\":\"a\",\"ts\":\"2026-01-02T00:00:00Z\"}\n",
            "{\"event\":\"start\",\"run_id\":\"b\",\"agent\":\"Beta\",\"task\":\"T2\",\"ts\":\"2026-01-01T00:00:01Z\"}\n",
            "{\"event\":\"start\",\"run_id\":\"c\",\"agent\":\"Alpha\",\"task\":\"T3\",\"ts\":\"invalid\"}\n",
        ));
        let all = agent_runs(&root.0, &Args::new()).unwrap();
        assert_eq!(all["runs"].as_array().unwrap().len(), 3);
        assert_eq!(all["runs"][2]["ts"], Value::Null);
        for (since, expected) in [
            ("2026-01-01T00:00:00Z", json!(["a", "b"])),
            ("2026-01-01T00:00:01Z", json!(["b"])),
            ("2026-01-01T00:00:02Z", json!([])),
        ] {
            let found = agent_runs(&root.0, &args(json!({"since": since}))).unwrap();
            let ids: Vec<_> = found["runs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| &r["run_id"])
                .collect();
            assert_eq!(json!(ids), expected);
        }
        let selected = agent_runs(&root.0, &args(json!({"agent":"alpha","task":"T3"}))).unwrap();
        assert_eq!(selected["runs"], json!([all["runs"][2]]));
        assert!(
            agent_runs(&root.0, &args(json!({"since": ""})))
                .unwrap_err()
                .starts_with("since:")
        );
    }

    #[test]
    fn bench_gives_the_newest_row_of_each_agent() {
        let root = Fixture::new("bench");
        assert_eq!(bench_results(&root.0).unwrap(), json!([]));
        for (agent, model, timestamp) in [("Alpha", "z", 0), ("Alpha", "a", 7), ("Beta", "b", 3)] {
            root.write(
                &format!("bench/bench-{timestamp}/result.json"),
                json!({
                    "suite":"core","version":1,"agent":agent,"model":model,
                    "timestamp":timestamp,"trials":1,
                    "attempts":[{"task":"one","trial":1,"pass":true}]
                })
                .to_string(),
            );
        }
        let rows = bench_results(&root.0).unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 2);
        assert_eq!(rows[0]["agent"], "Alpha");
        assert_eq!(rows[0]["last_run"], 7);
        assert_eq!(rows[1]["agent"], "Beta");
        assert_eq!(rows[1]["last_run"], 3);
        root.write("bench/bench-invalid/result.json", "{");
        assert!(bench_results(&root.0).is_err());
    }

    #[test]
    fn queue_pid_parsing_accepts_u64_max_and_rejects_overflow() {
        let root = Fixture::new("pids");
        root.write(
            "tasks/Alpha.started.json",
            r#"[{"task":"T1"},{"task":"T2"}]"#,
        );
        root.write("tasks/Beta.json", r#"[{"task":"T3"}]"#);
        root.write("tasks/Alpha.T1.pid", "18446744073709551615\n");
        root.write("tasks/Alpha.T2.pid", "18446744073709551616");
        for (state, task, queue) in [
            ("running", "T1", "Alpha"),
            ("started", "T2", "Alpha"),
            ("queued", "T3", "Beta"),
        ] {
            let found = queues(&root.0, &args(json!({"state":state}))).unwrap();
            let mut expected = json!({"task":task,"queue":queue,"state":state});
            if state == "running" {
                expected["pid"] = json!(u64::MAX);
            }
            assert_eq!(found["rows"], json!([expected]));
        }
        assert!(queues(&root.0, &args(json!({"state":"Running"}))).is_err());
    }

    #[test]
    fn profile_filters_completed_runs_by_agent() {
        let root = Fixture::new("profile");
        root.write(
            "records/events.jsonl",
            concat!(
                "invalid JSON\n",
                "{\"event\":\"end\",\"run_id\":\"a\",\"agent\":\"Codex\",\"model\":\"model-a\",\"exit\":0}\n",
                "{\"event\":\"end\",\"run_id\":\"b\",\"agent\":\"Grok\",\"model\":\"model-b\",\"exit\":1}\n",
                "{\"event\":\"start\",\"run_id\":\"c\",\"agent\":\"Grok\",\"model\":\"unfinished\"}\n",
            ),
        );
        let all = profile(&root.0, &args(json!({"agent":null}))).unwrap();
        assert_eq!(all["profiles"].as_array().unwrap().len(), 2);
        for (index, agent, model) in [(0, "codex", "model-a"), (1, "grok", "model-b")] {
            let filtered = profile(&root.0, &args(json!({"agent":agent}))).unwrap();
            assert_eq!(filtered["profiles"], json!([all["profiles"][index]]));
            assert_eq!(filtered["profiles"][0]["model"], model);
        }
        assert_eq!(
            profile(&root.0, &args(json!({"agent":""}))).unwrap()["profiles"],
            json!([])
        );
    }

    #[test]
    fn market_maps_each_source_and_accepts_a_missing_basket() {
        let root = Fixture::new("market");
        root.write("market/prices.json", "{");
        assert!(market(&root.0).unwrap_err().contains("prices.json"));
        root.write(
            "market/prices.json",
            json!({
                "schema":1, "source":"aeon", "date":"2026-02-03", "standard_price_per_task":0,
                "sources":[{"source":"one","url":"one","accepted":0,"flags":["stale"]},
                           {"source":"two","url":"two","accepted":9,"flags":[]},
                           {"source":42}]
            })
            .to_string(),
        );
        assert_eq!(
            market(&root.0).unwrap(),
            json!({
                "date":"2026-02-03","standard_price_per_task":0,"basket":null,
                "sources":{
                    "one":{"url":"one","accepted":0,"flags":["stale"],"fetched":"2026-02-03"},
                    "two":{"url":"two","accepted":9,"flags":[],"fetched":"2026-02-03"}
                }
            })
        );
    }

    /// Runs in one state add up; every state that has not ended is active.
    #[test]
    fn status_counts_repeated_states_and_lists_quiet_and_stalled_runs() {
        let root = Fixture::new("states");
        let now = crate::clock::now();
        for (id, minutes) in [("new", 0), ("still", 12), ("lost", 9000), ("gone", 9001)] {
            let ts = (now - chrono::TimeDelta::minutes(minutes)).to_rfc3339();
            root.write(
                &format!("logs/{id}/actions.jsonl"),
                format!(
                    "{}\n",
                    json!({"schema":1,"run_id":id,"type":"start","ts":ts,"agent":"Alpha"})
                ),
            );
        }
        // Without this machine's processes: a restart since would end them.
        let status = status_of(rows_on(&root.0, None).unwrap(), &Args::new());
        let alpha = &status["agents"]["Alpha"];
        assert_eq!(
            alpha["states"],
            json!({"running": 1, "quiet": 1, "stalled": 2})
        );
        let mut active: Vec<_> = alpha["active"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["run_id"].as_str().unwrap())
            .collect();
        active.sort_unstable();
        assert_eq!(active, ["gone", "lost", "new", "still"]);
    }

    /// A PID file left behind does not make a queued row look started.
    #[test]
    fn a_queued_row_never_takes_a_pid() {
        let root = Fixture::new("queued-pid");
        root.write("tasks/Alpha.json", r#"[{"task":"T1"}]"#);
        root.write("tasks/Alpha.T1.pid", "77");
        assert_eq!(
            queues(&root.0, &Args::new()).unwrap()["rows"],
            json!([{"task":"T1","queue":"Alpha","state":"queued"}])
        );
    }

    #[test]
    fn profile_reads_the_benchmark_folder() {
        let root = Fixture::new("profile-inputs");
        root.write(
            "records/events.jsonl",
            "{\"event\":\"end\",\"run_id\":\"a\",\"agent\":\"Codex\",\"model\":\"model-a\",\"exit\":0}\n",
        );
        root.write("benchmarks/aider/2026-01-02.json", r#"{"body":"none"}"#);
        let found = profile(&root.0, &Args::new()).unwrap();
        let row = &found["profiles"][0];
        assert!(row["published"].get("aider_polyglot").is_some(), "{row}");
    }
}
