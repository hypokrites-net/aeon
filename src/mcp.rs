// SPDX-License-Identifier: BSD-3-Clause
//! `aeon mcp [--root DIR]`, a Model Context Protocol server
//! over stdio only. Newline-delimited JSON-RPC 2.0, hand-written on
//! serde_json. stop_run, the agents_ writers, dispatch and event write:
//! stop_run requests a stop through the same wrapper protocol as the CLI,
//! dispatch starts `aeon run --a2a` and event publishes a CDEvents stage.
use crate::ledger::{cost, report, survival};
use crate::run::supervise;
use crate::wrong_line;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

pub const PROTOCOL_VERSION: &str = "2025-06-18";
pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;
pub const RESOURCE_NOT_FOUND: i64 = -32002;

/// `aeon mcp [--root DIR]`: serve stdin/stdout until stdin closes.
pub fn execute(args: Vec<OsString>) -> io::Result<()> {
    let root = parse_args(args)?;
    let stdin = io::stdin();
    serve(&root, stdin.lock(), io::stdout().lock())
}

fn parse_args(args: Vec<OsString>) -> io::Result<PathBuf> {
    let mut args = args.into_iter();
    let mut root = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--root") if root.is_none() => {
                root = Some(args.next().ok_or_else(wrong_line)?.into())
            }
            _ => return Err(wrong_line()),
        }
    }
    match root {
        Some(r) => Ok(r),
        None => crate::store::root(),
    }
}

/// The longest request line accepted, in bytes, without its line end.
/// A longer line is skipped to its newline and answered with a parse error.
pub const MAX_LINE: usize = 1 << 20;

/// One message per line in, one response per request line out (none for
/// notifications). Lines end in LF or CRLF; the last may have no end.
/// A line over [`MAX_LINE`] bytes or not UTF-8 gets a parse error (id
/// null) and serving goes on. Returns when `input` ends.
pub fn serve(root: &Path, mut input: impl BufRead, mut output: impl Write) -> io::Result<()> {
    let mut buf = Vec::new();
    while let Some(fits) = read_line(&mut input, &mut buf)? {
        let reply = if !fits {
            Some(error(
                Value::Null,
                PARSE_ERROR,
                "parse error: line too long",
            ))
        } else {
            match std::str::from_utf8(&buf) {
                Ok(line) if line.trim().is_empty() => continue,
                Ok(line) => handle(root, line),
                Err(_) => Some(error(Value::Null, PARSE_ERROR, "parse error: not UTF-8")),
            }
        };
        if let Some(reply) = reply {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
    Ok(())
}

/// Read one line into `buf` without its LF or CRLF, keeping at most
/// `MAX_LINE` bytes. None at end of input; Some(false) when the line was
/// longer (its rest is consumed and dropped).
fn read_line(input: &mut impl BufRead, buf: &mut Vec<u8>) -> io::Result<Option<bool>> {
    buf.clear();
    let mut seen = false;
    let mut over = false;
    loop {
        let chunk = match input.fill_buf() {
            Ok(c) => c,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if chunk.is_empty() {
            break;
        }
        seen = true;
        let (part, done) = match chunk.iter().position(|&b| b == b'\n') {
            Some(i) => (&chunk[..i], Some(i + 1)),
            None => (chunk, None),
        };
        // Keep one byte past the cap so a CR before LF can still be cut.
        let room = (MAX_LINE + 1).saturating_sub(buf.len());
        if part.len() > room {
            over = true;
        }
        if !over {
            buf.extend_from_slice(part);
        }
        let used = done.unwrap_or(chunk.len());
        input.consume(used);
        if done.is_some() {
            break;
        }
    }
    if !seen {
        return Ok(None);
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    Ok(Some(!over && buf.len() <= MAX_LINE))
}

/// Answer one message; None for a notification.
pub fn handle(root: &Path, line: &str) -> Option<Value> {
    let msg: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            return Some(error(
                Value::Null,
                PARSE_ERROR,
                &format!("parse error: {e}"),
            ));
        }
    };
    let id = msg.get("id").cloned();
    let valid_id = id
        .as_ref()
        .is_none_or(|i| i.is_string() || i.is_number() || i.is_null());
    let method = msg.get("method").and_then(Value::as_str);
    let (Some(method), true, true) = (method, msg["jsonrpc"] == "2.0", valid_id) else {
        return Some(error(
            id.filter(|_| valid_id).unwrap_or(Value::Null),
            INVALID_REQUEST,
            "invalid request",
        ));
    };
    // Notifications (no id) never get a reply, known or not.
    let id = id?;
    let params = msg.get("params").cloned().unwrap_or(json!({}));
    if !params.is_object() {
        return Some(error(id, INVALID_PARAMS, "params must be an object"));
    }
    Some(match call(root, method, &params) {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err((code, message)) => error(id, code, &message),
    })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

type Reply = Result<Value, (i64, String)>;

fn call(root: &Path, method: &str, params: &Value) -> Reply {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {"tools": {"listChanged": false}, "resources": {"listChanged": false}},
            "serverInfo": {"name": "aeon", "version": env!("AEON_VERSION")},
            "instructions": match crate::run::pause::notice(root) {
                Ok(Some(why)) => format!("Aeon {why}. Do not dispatch work. {}",instructions()),
                _=>instructions()
            }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools()})),
        "tools/call" => {
            let pause =
                crate::run::pause::notice(root).map_err(|e| (INTERNAL_ERROR, e.to_string()))?;
            if let Some(why) = &pause
                && params["name"] == "dispatch"
            {
                return Ok(
                    json!({"content":[{"type":"text","text":format!("dispatch refused: {why}")}],"isError":true}),
                );
            }
            let mut reply = tool_call(root, params)?;
            if let Some(why) = pause
                && let Some(content) = reply["content"].as_array_mut()
            {
                content.push(
                    json!({"type":"text","text":format!("Aeon {why}. Do not dispatch work.")}),
                );
            }
            Ok(reply)
        }
        "resources/list" => Ok(json!({"resources": reports::resources(root)})),
        "resources/read" => match params.get("uri").and_then(Value::as_str) {
            Some(uri) => reports::read(root, uri),
            None => Err((INVALID_PARAMS, "missing uri".into())),
        },
        _ => Err((METHOD_NOT_FOUND, format!("method not found: {method}"))),
    }
}

/// What `initialize` tells the client; the writers come from the tool table.
fn instructions() -> String {
    let changing: Vec<&str> = TOOLS
        .iter()
        .map(|(name, ..)| *name)
        .filter(|name| writes(name))
        .collect();
    format!(
        "Tools return JSON as text content. These request or make a change: {}. Every other tool only reads.",
        changing.join(", ")
    )
}

/// The registry tools, on Aeon's own home.
pub fn agents_tool(
    home: &Path,
    name: &str,
    args: &serde_json::Map<String, Value>,
) -> io::Result<Value> {
    use crate::agents::registry::{Book, Patch};
    let invalid = |why: String| io::Error::new(io::ErrorKind::InvalidInput, why);
    if name == "agents_list" {
        return Ok(Book::open(home)?.to_json());
    }
    let agent = args.get("name").and_then(Value::as_str);
    let agent = agent.ok_or_else(|| invalid(format!("{name}: name is required")))?;
    let patch = Patch::from_json(args)?;
    Book::change(home, |book| match name {
        "agents_add" => book.add(agent, patch.entry()),
        "agents_set" => book.set(agent, &patch),
        "agents_remove" => book.remove(agent).map(drop),
        _ => Err(invalid("unknown agents tool".into())),
    })?;
    Ok(json!({"agent": agent, "done": name.trim_start_matches("agents_")}))
}

/// The tool table: name, description, accepted arguments (name, JSON type).
type ToolSpec = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);
const AGENT_ARGS: &[(&str, &str)] = &[
    ("name", "string"),
    ("host", "string"),
    ("cli", "string"),
    ("models", "array"),
    ("pairs", "object"),
    ("default", "string"),
    ("default_effort", "string"),
    ("retired", "boolean"),
];
const FEEDBACK: &[(&str, &str)] = &[
    ("run_ids", "array"),
    ("run_id", "string"),
    ("by", "string"),
    ("reason", "string"),
    ("fault", "string"),
    ("evidence", "string"),
    ("fix", "string"),
    ("dry_run", "boolean"),
    ("include_landed", "boolean"),
    ("agent", "string"),
    ("model", "string"),
    ("effort", "string"),
    ("task", "string"),
    ("cause", "string"),
    ("since", "string"),
    ("until", "string"),
    ("match", "string"),
];
const RESTORE: &[(&str, &str)] = &[
    ("run_ids", "array"),
    ("run_id", "string"),
    ("by", "string"),
    ("dry_run", "boolean"),
    ("agent", "string"),
    ("model", "string"),
    ("effort", "string"),
    ("task", "string"),
    ("cause", "string"),
    ("since", "string"),
    ("until", "string"),
    ("match", "string"),
];
const TOOLS: &[ToolSpec] = &[
    (
        "flag_runs",
        "Propose excluding run_ids or runs matching all filters. Supply by (your model), reason and optionally evidence and fix. Unsupported or self reports wait for the owner. Preview unless dry_run is false.",
        FEEDBACK,
    ),
    (
        "strike_runs",
        "Exclude run_ids or runs matching all filters. Supply by (your model) and reason. Self reports wait for the owner. Preview unless dry_run is false.",
        FEEDBACK,
    ),
    (
        "unstrike_runs",
        "Restore program strikes by run_ids or filters. Supply by (your model). Owner decisions stand. Preview unless dry_run is false.",
        RESTORE,
    ),
    (
        "ledger_report",
        "Lines per 10 cents and value against the market per task, agent and model at 0/7/30/90 days; the document of `aeon ledger report --json`, read from ROOT/records.db as stored.",
        &[],
    ),
    (
        "ledger_cost",
        "True cost per task (runs, failed attempts, fix rounds, orchestration share); the document of `aeon ledger cost --json`, priced in memory from the stored ROOT/records.db without rebuilding it.",
        &[],
    ),
    (
        "ledger_survival",
        "Survival checks stored in ROOT/records.db: per landed commit, lines alive (test/code) at each check day. Never runs git. Optional `commit` keeps commits starting with that prefix.",
        &[("commit", "string")],
    ),
    (
        "agent_status",
        "Live agent state from the run logs under ROOT/logs (the rows of `aeon runs --json`): per agent, counts by state and the runs that are running, quiet or stalled. Optional `agent`.",
        &[("agent", "string")],
    ),
    (
        "agent_runs",
        "Run records from ROOT/records/*.jsonl (start, end, verdict and other stages per run_id). Optional `agent`, `task`, and `since` (RFC 3339, compared with the run's earliest timestamp).",
        &[("agent", "string"), ("task", "string"), ("since", "string")],
    ),
    (
        "queues",
        "Recorded task rows from the state dir's tasks/ (aeon record file): <Agent>.json rows are queued, <Agent>.started.json rows started, running when <Agent>.<task>.pid exists. Rows that are not objects are left out and named under `skipped` (file, row), and so is a file that is not a JSON list (file, error). Optional `agent` and `state` (queued, started, running).",
        &[("agent", "string"), ("state", "string")],
    ),
    (
        "profile",
        "Per agent and model strengths and weaknesses; the document of `aeon profile --json --root ROOT`. Optional `agent`.",
        &[("agent", "string")],
    ),
    (
        "market",
        "The market basket (members, weights, P_std, as-of dates) and each source's fetched date, from the state dir's market/prices.json as `aeon market show --json` reads it. Never fetches.",
        &[],
    ),
    (
        "report_list",
        "The built-in reports (`aeon report list`) and, per report, the dates built under ROOT/reports/NAME (json and html).",
        &[],
    ),
    (
        "report",
        "One built-in report. `name` (required, from report_list); `day` YYYY-MM-DD or `today` (default today); `format` json (default: the built ROOT/reports/NAME/DAY.json, else computed as `aeon report NAME json`) or html (the built page, else the report's rendering). An unknown report or a day without HTML is a -32602 error.",
        &[("name", "string"), ("day", "string"), ("format", "string")],
    ),
    (
        "runs",
        "Run snapshots from ROOT/logs as in aeon runs --json, without recording flags. A run that is lost, orphan, leftover or stalled has `zombie`: condition, why, age_ms, resident_bytes and processes; runs in such a condition that ROOT/events.jsonl knows elsewhere are added.",
        &[],
    ),
    (
        "bench_results",
        "Latest aeon bench report --json row per agent by last_run, from ROOT/bench.",
        &[],
    ),
    (
        "tuning",
        "Stored tuning parameters per agent (model, effort, temperature, top_p, top_k, seed, tier, template, level, gains, pid, tune, winners) from the state dir's tuning-state.json, as in aeon tune show --json. Served on request; Aeon never applies them. Optional `agent` (case-insensitive).",
        &[("agent", "string")],
    ),
    (
        "quota",
        "Latest stored plan reading per agent and window from ROOT/records.db and ROOT/records/*.jsonl, whichever is newer, as in aeon quota --json. Optional agent filter (case-insensitive).",
        &[("agent", "string")],
    ),
    (
        "agents_list",
        "Aeon's own agent registry (agents.json in Aeon's home), as aeon agents list --json: host, cli, models, model·effort pairs, source (builtin, enrolled, discovered), first_seen, last_seen.",
        &[],
    ),
    (
        "agents_add",
        "Enrol an agent in Aeon's registry, as aeon agents add. Required `name` and `host` (subscription, openrouter, local); optional `cli`, `models` (array), `pairs` (object: model -> array of efforts), `default`, `default_effort`, `retired` (boolean: pace, quota and profile leave the agent out).",
        AGENT_ARGS,
    ),
    (
        "agents_set",
        "Change an enrolled agent, as aeon agents set. Required `name`; the other fields as in agents_add (a model's efforts given replace its old ones).",
        AGENT_ARGS,
    ),
    (
        "agents_remove",
        "Remove an agent from Aeon's registry, as aeon agents remove. Required `name`.",
        &[("name", "string")],
    ),
    (
        "stop_run",
        "Request a stop for the required run_id, under ROOT/logs or where ROOT/events.jsonl says it logs, and wait for acknowledgement, as in aeon stop RUN-ID. Of a run whose aeon run is gone it ends the processes the run's log names and their children, no others. Never starts a run.",
        &[("run_id", "string")],
    ),
    (
        "dispatch",
        "Dispatch an A2A 1.0 task, as aeon run --a2a: `task` (required, an A2A Task: id, contextId, metadata liminal.role, effort, repo, files, needs, brief, agent, model, run, command, title; a task without liminal.agent is refused, Aeon never chooses one) and optional `command` (array, the worker's command line, as liminal.command). Starts the worker under ROOT and returns taskId, runId and pid; its A2A and CDEvents events go to Aeon's event log and liminal-net.",
        &[("task", "object"), ("command", "array")],
    ),
    (
        "event",
        "Publish a CDEvents stage for a task, as aeon event: required `type` (change.created, change.updated, change.reviewed, change.merged, change.abandoned, testcaserun.started, testcaserun.finished) and `task`; optional `subject`, `repo`, `outcome` (testcaserun.finished: success, failure, cancel, error), `reason` (change.abandoned: rejected, superseded), `agent`, `model`, `effort`, `run_id`, `commit`, the line counts `added`, `removed`, `test_lines`, `code_lines`, the exact `cost_usd`, `title` (what the run is called), `reviewer` (who reviewed it: a name that gives nobody a right) and `at` (change.merged: when it landed, RFC 3339, not later than now and not before the run ended). A landing (change.merged) or a rejection with its `run_id` becomes a row of records.db. Returns the CloudEvent.",
        &[
            ("type", "string"),
            ("task", "string"),
            ("subject", "string"),
            ("repo", "string"),
            ("outcome", "string"),
            ("reason", "string"),
            ("agent", "string"),
            ("model", "string"),
            ("effort", "string"),
            ("run_id", "string"),
            ("commit", "string"),
            ("added", "integer"),
            ("removed", "integer"),
            ("test_lines", "integer"),
            ("code_lines", "integer"),
            ("cost_usd", "number"),
            ("title", "string"),
            ("reviewer", "string"),
            ("at", "string"),
        ],
    ),
    (
        "card",
        "Aeon's own A2A Agent Card, as aeon card: skills and the liminal.* extension (URI and version).",
        &[],
    ),
    (
        "protocols",
        "The standards, versions and types Aeon understands, as aeon protocols.",
        &[],
    ),
];

/// Tools that change something (readOnlyHint false).
fn writes(name: &str) -> bool {
    matches!(
        name,
        "flag_runs" | "strike_runs" | "unstrike_runs" | "stop_run" | "dispatch" | "event"
    ) || (name.starts_with("agents_") && name != "agents_list")
}

fn tools() -> Vec<Value> {
    TOOLS
        .iter()
        .map(|(name, description, args)| {
            let properties: serde_json::Map<String, Value> = args
                .iter()
                .map(|(a, t)| (a.to_string(), json!({"type": t})))
                .collect();
            let mut schema =
                json!({"type": "object", "properties": properties, "additionalProperties": false});
            if matches!(*name, "flag_runs" | "strike_runs" | "unstrike_runs") {
                schema["required"] = if *name == "unstrike_runs" {
                    json!(["by"])
                } else {
                    json!(["by", "reason"])
                };
                schema["properties"]["dry_run"]["default"] = true.into();
                schema["properties"]["run_ids"]["items"] = json!({"type":"string"});
            }
            if *name == "stop_run" {
                schema["required"] = json!(["run_id"]);
            }
            if name.starts_with("agents_") && *name != "agents_list" {
                schema["required"] = json!(["name"]);
            }
            if *name == "dispatch" {
                schema["required"] = json!(["task"]);
            }
            if *name == "event" {
                schema["required"] = json!(["type", "task"]);
            }
            json!({
                "name": name,
                "description": description,
                "inputSchema": schema,
                "annotations": {"readOnlyHint": !writes(name), "openWorldHint": false}
            })
        })
        .collect()
}

fn tool_call(root: &Path, params: &Value) -> Reply {
    let bad = |m: String| (INVALID_PARAMS, m);
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("missing tool name".into()))?;
    let (_, _, accepted) = TOOLS
        .iter()
        .find(|(n, _, _)| *n == name)
        .ok_or_else(|| bad(format!("unknown tool: {name}")))?;
    let args = match params.get("arguments") {
        None => serde_json::Map::new(),
        Some(Value::Object(m)) => m.clone(),
        Some(_) => return Err(bad("arguments must be an object".into())),
    };
    for (key, value) in &args {
        let Some((_, ty)) = accepted.iter().find(|(a, _)| a == key) else {
            return Err(bad(format!("{name}: unknown argument {key}")));
        };
        if *ty == "string" && !value.is_string()
            || *ty == "boolean" && !value.is_boolean()
            || *ty == "array" && !value.is_array()
            || *ty == "object" && !value.is_object()
            || *ty == "integer" && !value.is_u64()
            || *ty == "number" && !value.is_number()
        {
            return Err(bad(format!(
                "{name}: {key} must be a{} {ty}",
                if matches!(*ty, "array" | "object" | "integer") {
                    "n"
                } else {
                    ""
                }
            )));
        }
    }
    if name == "report" {
        return reports::tool(root, &args);
    }
    if name == "dispatch" {
        // A task that cannot make a run is the caller's error; nothing starts.
        protocol::check_dispatch(&args).map_err(bad)?;
    }
    if name == "event" {
        let req = protocol::event_request(&args).map_err(bad)?;
        let kind = crate::protocol::cdevents::by_name(&req.kind)
            .ok_or_else(|| bad(format!("event: unknown type {}", req.kind)))?;
        crate::protocol::cdevents::check(kind, &req.detail)
            .map_err(|e| bad(format!("event: {e}")))?;
        crate::protocol::a2a::Task::from_value(&json!({"id": req.task}))
            .map_err(|e| bad(format!("event: {e}")))?;
    }
    if name.starts_with("agents_") {
        return match agents_tool(&crate::agents::registry::home(), name, &args) {
            Err(e) if e.kind() == io::ErrorKind::InvalidInput => Err(bad(e.to_string())),
            other => Ok(match other {
                Ok(v) => {
                    json!({"content": [{"type": "text", "text": v.to_string()}], "isError": false})
                }
                Err(e) => {
                    json!({"content": [{"type": "text", "text": json!({"error": e.to_string()}).to_string()}], "isError": true})
                }
            }),
        };
    }
    let data = match name {
        "flag_runs" | "strike_runs" | "unstrike_runs" => tools::feedback(root, name, args),
        "report_list" => Ok(reports::list(root)),
        "ledger_report" => snapshot(root).and_then(|conn| {
            report::compute(
                &conn,
                cost::market(root).as_ref(),
                &*crate::strike::Strikes::load(root)?,
            )
        }),
        "ledger_cost" => {
            snapshot(root).and_then(|mut conn| cost::apply(&mut conn, root).map(|c| c.to_json()))
        }
        "card" => Ok(crate::protocol::card()),
        "protocols" => Ok(crate::protocol::protocols()),
        "dispatch" => protocol::dispatch(root, &args),
        "event" => protocol::event(
            &args,
            &crate::store::default_root(),
            crate::protocol::dispatch::sinks(),
            Box::new(crate::clock::stamp),
        )
        .inspect(|_| crate::protocol::dispatch::record(crate::store::root().ok().as_deref())),
        "agent_status" => tools::agent_status(root, &args),
        "agent_runs" => tools::agent_runs(root, &args),
        "queues" => tools::queues(root, &args),
        "profile" => tools::profile(root, &args),
        "market" => tools::market(root),
        "runs" => tools::run_rows(root).map(Value::Array),
        "bench_results" => tools::bench_results(root),
        "quota" => Ok(tools::quota(root, &args)),
        "tuning" => crate::prompt::tuning(root, args.get("agent").and_then(Value::as_str))
            .map_err(|e| e.to_string()),
        "stop_run" => {
            let id = args
                .get("run_id")
                .and_then(Value::as_str)
                .filter(|id| supervise::valid_stop_id(id))
                .ok_or_else(|| bad("stop_run: expected a valid run_id".into()))?;
            supervise::Command::Stop(id.into())
                .execute(&supervise::stop_root(root, id, root.join("logs")), None)
                .map(|()| json!({"run_id":id,"stopped":true}))
                .map_err(|e| e.to_string())
        }
        _ => snapshot(root).and_then(|conn| {
            survival_json(
                &conn,
                args.get("commit").and_then(Value::as_str).unwrap_or(""),
            )
        }),
    };
    Ok(match data {
        Ok(mut v) => {
            // Figures say so when the records they rest on are not whole.
            if matches!(name, "ledger_report" | "ledger_cost" | "profile") {
                crate::chain::note(root, &mut v);
            }
            if matches!(name, "ledger_report" | "profile") {
                crate::host::note(root, &mut v);
            }
            json!({"content": [{"type": "text", "text": v.to_string()}], "isError": false})
        }
        Err(e) => json!({
            "content": [{"type": "text", "text": json!({"error": e}).to_string()}],
            "isError": true
        }),
    })
}

/// Copy ROOT/records.db into an in-memory database, so computing never
/// writes the file (report and cost both add schema and rows as they go).
pub(crate) fn snapshot(root: &Path) -> Result<Connection, String> {
    let db = crate::store::ledger_db(root);
    if !db.is_file() {
        return Err(format!(
            "{}: missing; run aeon ledger build first",
            db.display()
        ));
    }
    let e = |e: rusqlite::Error| format!("{}: {e}", db.display());
    let conn = Connection::open_in_memory().map_err(e)?;
    conn.execute("ATTACH DATABASE ?1 AS src", [db.to_string_lossy()])
        .map_err(e)?;
    let tables: Vec<(String, String)> = conn
        .prepare(
            "SELECT name, sql FROM src.sqlite_master
             WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND sql IS NOT NULL",
        )
        .and_then(|mut s| {
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()
        })
        .map_err(e)?;
    for (name, sql) in tables {
        let quoted = name.replace('"', "\"\"");
        conn.execute_batch(&format!(
            "{sql}; INSERT INTO main.\"{quoted}\" SELECT * FROM src.\"{quoted}\";"
        ))
        .map_err(e)?;
    }
    conn.execute_batch("DETACH DATABASE src").map_err(e)?;
    Ok(conn)
}

fn survival_json(conn: &Connection, prefix: &str) -> Result<Value, String> {
    let e = |e: rusqlite::Error| e.to_string();
    survival::ensure_columns(conn).map_err(e)?;
    let mut stmt = conn
        .prepare(
            "SELECT s.commit_id, s.check_date, s.days, s.lines_alive, s.test_alive, s.code_alive,
                    l.repo, l.test_lines, l.code_lines
             FROM survival s
             LEFT JOIN (SELECT commit_id, MIN(repo) AS repo, SUM(test_lines) AS test_lines,
                               SUM(code_lines) AS code_lines
                        FROM landing GROUP BY commit_id) l USING (commit_id)
             WHERE substr(s.commit_id, 1, length(?1)) = ?1
             ORDER BY s.commit_id, s.check_date",
        )
        .map_err(e)?;
    let checks: Vec<Value> = stmt
        .query_map([prefix], |r| {
            Ok(json!({
                "commit": r.get::<_, Option<String>>(0)?,
                "check_date": r.get::<_, Option<String>>(1)?,
                "days": r.get::<_, Option<i64>>(2)?,
                "lines_alive": r.get::<_, Option<i64>>(3)?,
                "test_alive": r.get::<_, Option<i64>>(4)?,
                "code_alive": r.get::<_, Option<i64>>(5)?,
                "repo": r.get::<_, Option<String>>(6)?,
                "landed_test_lines": r.get::<_, Option<i64>>(7)?,
                "landed_code_lines": r.get::<_, Option<i64>>(8)?,
            }))
        })
        .map_err(e)?
        .collect::<Result<_, _>>()
        .map_err(e)?;
    Ok(json!({"checks": checks}))
}

pub mod protocol;
mod reports;
pub(crate) mod tools;

#[cfg(test)]
mod tests;
