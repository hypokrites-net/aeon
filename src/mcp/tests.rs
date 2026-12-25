// SPDX-License-Identifier: BSD-3-Clause
//! In-memory transcripts against `serve`: no processes, no network.
use super::*;
use chrono::NaiveDate;
use std::fs;

fn temp(name: &str) -> crate::scratch::Scratch {
    crate::scratch::test_dir(&format!("mcp-{name}"))
}

/// A built records.db from the ledger-cost fixture, plus two survival checks.
fn built(name: &str) -> crate::scratch::Scratch {
    let root = temp(name);
    crate::scratch::copy_tree(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ledger-cost"),
        &root,
    );
    cost::build(&root).unwrap();
    let c = Connection::open(crate::store::ledger_db(&root)).unwrap();
    survival::ensure_columns(&c).unwrap();
    c.execute_batch(
        "INSERT INTO survival (commit_id, check_date, lines_alive, days, test_alive, code_alive) VALUES
           ('abc1','2026-12-01',90,0,10,80), ('abc1','2026-12-08',70,7,5,65),
           ('def2','2026-12-02',40,0,0,40);",
    )
    .unwrap();
    root
}

/// Feed a transcript, return one parsed reply per output line.
fn transcript(root: &Path, lines: &[Value]) -> Vec<Value> {
    let input: String = lines.iter().map(|l| format!("{l}\n")).collect();
    transcript_raw(root, &input)
}

fn transcript_raw(root: &Path, input: &str) -> Vec<Value> {
    let mut out = Vec::new();
    serve(root, input.as_bytes(), &mut out).unwrap();
    String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn req(id: i64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

fn tool(root: &Path, name: &str, args: Value) -> Value {
    let r = transcript(
        root,
        &[req(
            1,
            "tools/call",
            json!({"name": name, "arguments": args}),
        )],
    );
    assert_eq!(r.len(), 1);
    r[0]["result"].clone()
}

fn body(result: &Value) -> Value {
    assert_eq!(result["content"][0]["type"], "text");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn handshake_then_ping() {
    let root = temp("handshake");
    let r = transcript(
        &root,
        &[
            req(
                1,
                "initialize",
                json!({"protocolVersion": PROTOCOL_VERSION, "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
            ),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            req(2, "ping", json!({})),
        ],
    );
    assert_eq!(r.len(), 2, "the notification gets no reply");
    assert_eq!(r[0]["id"], 1);
    assert_eq!(r[0]["jsonrpc"], "2.0");
    assert_eq!(r[0]["result"]["protocolVersion"], PROTOCOL_VERSION);
    assert_eq!(r[0]["result"]["serverInfo"]["name"], "aeon");
    assert_eq!(
        r[0]["result"]["serverInfo"]["version"],
        env!("AEON_VERSION")
    );
    assert!(r[0]["result"]["capabilities"]["tools"].is_object());
    assert!(r[0]["result"]["capabilities"]["resources"].is_object());
    assert_eq!(r[1], json!({"jsonrpc": "2.0", "id": 2, "result": {}}));
}

#[test]
fn lists_tools_with_schemas_and_write_hint_for_stop() {
    let root = temp("list");
    let r = transcript(&root, &[req(7, "tools/list", json!({}))]);
    let tools = r[0]["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        [
            "flag_runs",
            "strike_runs",
            "unstrike_runs",
            "ledger_report",
            "ledger_cost",
            "ledger_survival",
            "agent_status",
            "agent_runs",
            "queues",
            "profile",
            "market",
            "report_list",
            "report",
            "runs",
            "bench_results",
            "tuning",
            "quota",
            "agents_list",
            "agents_add",
            "agents_set",
            "agents_remove",
            "stop_run",
            "dispatch",
            "event",
            "card",
            "protocols"
        ]
    );
    for t in tools {
        assert_eq!(t["inputSchema"]["type"], "object");
        let name = t["name"].as_str().unwrap();
        let writes = matches!(
            name,
            "flag_runs" | "strike_runs" | "unstrike_runs" | "stop_run" | "dispatch" | "event"
        ) || (name.starts_with("agents_") && name != "agents_list");
        assert_eq!(t["annotations"]["readOnlyHint"], !writes);
        assert_eq!(t["inputSchema"]["additionalProperties"], false);
        assert!(!t["description"].as_str().unwrap().is_empty());
    }
    let schema = |name: &str| &tools.iter().find(|t| t["name"] == name).unwrap()["inputSchema"];
    for name in ["flag_runs", "strike_runs", "unstrike_runs"] {
        assert_eq!(schema(name)["properties"]["dry_run"]["default"], true);
        assert_eq!(
            schema(name)["properties"]["run_ids"]["items"]["type"],
            "string"
        );
    }
    // Restoring takes no reason, so it does not offer one.
    assert!(schema("strike_runs")["properties"]["reason"].is_object());
    assert!(schema("unstrike_runs")["properties"]["reason"].is_null());
    assert_eq!(schema("quota")["properties"]["agent"]["type"], "string");
    assert!(schema("quota").get("required").is_none());
    assert_eq!(schema("stop_run")["properties"]["run_id"]["type"], "string");
    assert_eq!(schema("stop_run")["required"], json!(["run_id"]));
    assert_eq!(
        schema("ledger_survival")["properties"]["commit"]["type"],
        "string"
    );
    let r = transcript(&root, &[req(8, "resources/list", json!({}))]);
    let uris: Vec<&str> = r[0]["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["uri"].as_str().unwrap())
        .collect();
    assert_eq!(
        uris,
        [
            "report://hourly/today/json",
            "report://ledger/today/json",
            "report://weekly/today/json",
            "report://usage/today/json"
        ]
    );
}

/// A report that needs arguments (`agent`) has no resources but stays in
/// report_list.
#[test]
fn reports_needing_args_are_not_resources() {
    let root = crate::scratch::test_dir("mcp-t607");
    let uris: Vec<String> = super::reports::resources(&root)
        .iter()
        .map(|v| v["uri"].as_str().unwrap().to_string())
        .collect();
    assert!(
        !uris.iter().any(|u| u.starts_with("report://agent")),
        "{uris:?}"
    );
    assert!(uris.iter().any(|u| u == "report://weekly/today/json"));
    let listed = super::reports::list(&root);
    assert!(
        listed["reports"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["name"] == "agent")
    );
}

#[test]
fn tools_match_the_cli_documents_and_leave_ledger_db_untouched() {
    let root = built("match");
    let before = fs::read(crate::store::ledger_db(&root)).unwrap();
    let report = tool(&root, "ledger_report", json!({}));
    let cost_v = tool(&root, "ledger_cost", json!({}));
    let surv = tool(&root, "ledger_survival", json!({}));
    assert_eq!(
        fs::read(crate::store::ledger_db(&root)).unwrap(),
        before,
        "read-only"
    );
    for r in [&report, &cost_v, &surv] {
        assert_eq!(r["isError"], false);
    }
    // ledger cost --json rebuilds from the same jsonl; ledger report reads it.
    assert_eq!(body(&cost_v), cost::report(&root).unwrap());
    assert_eq!(body(&report), report::report(&root).unwrap());
    assert!(!body(&cost_v)["tasks"].as_array().unwrap().is_empty());

    let checks = body(&surv)["checks"].as_array().unwrap().clone();
    assert_eq!(checks.len(), 3);
    assert_eq!(checks[1]["commit"], "abc1");
    assert_eq!(checks[1]["days"], 7);
    assert_eq!(checks[1]["lines_alive"], 70);
    assert_eq!(checks[1]["test_alive"], 5);
    assert_eq!(checks[1]["code_alive"], 65);
    let only = tool(&root, "ledger_survival", json!({"commit": "def"}));
    let only = body(&only)["checks"].as_array().unwrap().clone();
    assert_eq!(only.len(), 1);
    assert_eq!(only[0]["commit"], "def2");
}

#[test]
fn tools_on_an_empty_root_report_a_tool_error() {
    let root = temp("empty");
    for name in ["ledger_report", "ledger_cost", "ledger_survival"] {
        let r = tool(&root, name, json!({}));
        assert_eq!(r["isError"], true, "{name}");
        assert!(body(&r)["error"].as_str().unwrap().contains("ledger build"));
    }
    assert!(!crate::store::ledger_db(&root).exists(), "nothing created");
}

#[test]
fn error_codes() {
    let root = temp("errors");
    let r = transcript_raw(&root, "{not json\n");
    assert_eq!(r[0]["error"]["code"], PARSE_ERROR);
    assert_eq!(r[0]["id"], Value::Null);

    let r = transcript(
        &root,
        &[
            req(1, "nope/never", json!({})),
            req(2, "tools/call", json!({"name": "ledger_dispatch"})),
            req(3, "tools/call", json!({})),
            req(
                4,
                "tools/call",
                json!({"name": "ledger_survival", "arguments": {"commit": 5}}),
            ),
            req(
                5,
                "tools/call",
                json!({"name": "ledger_report", "arguments": {"x": 1}}),
            ),
            req(
                6,
                "tools/call",
                json!({"name": "ledger_report", "arguments": []}),
            ),
            req(7, "resources/read", json!({})),
            req(
                8,
                "resources/read",
                json!({"uri": "report://none/today/json"}),
            ),
            json!({"jsonrpc": "2.0", "id": 9, "method": "ping", "params": [1]}),
            json!({"jsonrpc": "1.0", "id": 10, "method": "ping"}),
            json!({"jsonrpc": "2.0", "method": "notifications/unknown"}),
        ],
    );
    let codes: Vec<(i64, i64)> = r
        .iter()
        .map(|v| {
            (
                v["id"].as_i64().unwrap(),
                v["error"]["code"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        codes,
        [
            (1, METHOD_NOT_FOUND),
            (2, INVALID_PARAMS),
            (3, INVALID_PARAMS),
            (4, INVALID_PARAMS),
            (5, INVALID_PARAMS),
            (6, INVALID_PARAMS),
            (7, INVALID_PARAMS),
            (8, RESOURCE_NOT_FOUND),
            (9, INVALID_PARAMS),
            (10, INVALID_REQUEST),
        ]
    );
}

/// One message alone and its one reply.
fn one(root: &Path, message: &Value) -> Value {
    let replies = transcript(root, std::slice::from_ref(message));
    assert_eq!(replies.len(), 1, "{message}");
    replies[0].clone()
}

/// The whole error reply, with the code as the number the protocol documents.
fn assert_refused(reply: &Value, id: &Value, code: i64, message: &str) {
    assert_eq!(reply["jsonrpc"], "2.0", "{reply}");
    assert_eq!(&reply["id"], id, "{reply}");
    assert_eq!(reply["error"]["code"], code, "{reply}");
    let text = reply["error"]["message"].as_str().unwrap();
    assert!(text.contains(message), "{text}");
    assert!(reply.get("result").is_none(), "{reply}");
}

/// Only `"jsonrpc": "2.0"` is served. Each refused request is served
/// once its version alone is put right, so nothing else caused the refusal.
#[test]
fn a_wrong_jsonrpc_version_is_an_invalid_request() {
    let root = temp("version");
    let versions = [
        json!("1.0"),
        json!("2"),
        json!("2.0 "),
        json!("2.00"),
        json!("3.0"),
        json!(""),
        json!(2.0),
        json!(2),
        json!(["2.0"]),
        Value::Null,
    ];
    for id in [json!(41), json!("call-41"), json!("")] {
        let mut good = json!({"jsonrpc": "2.0", "id": id, "method": "ping"});
        assert_eq!(
            one(&root, &good),
            json!({"jsonrpc": "2.0", "id": id, "result": {}})
        );
        for version in &versions {
            good["jsonrpc"] = version.clone();
            assert_refused(&one(&root, &good), &id, -32600, "invalid request");
        }
        good.as_object_mut().unwrap().remove("jsonrpc");
        assert_refused(&one(&root, &good), &id, -32600, "invalid request");
    }
    // Without an id a wrong version is still answered, with a null id.
    let stray = json!({"jsonrpc": "1.0", "method": "ping"});
    assert_refused(&one(&root, &stray), &Value::Null, -32600, "invalid request");
}

#[test]
fn a_request_without_a_method_or_with_an_unusable_id_is_invalid() {
    let root = temp("invalid-request");
    for (message, id) in [
        (json!({"jsonrpc": "2.0", "id": 12}), json!(12)),
        (json!({"jsonrpc": "2.0", "id": "m"}), json!("m")),
        (
            json!({"jsonrpc": "2.0", "id": "m", "method": 5}),
            json!("m"),
        ),
        (
            json!({"jsonrpc": "2.0", "id": 13, "method": null}),
            json!(13),
        ),
        // An id that is no string, number or null is never echoed.
        (
            json!({"jsonrpc": "2.0", "id": {"a": 1}, "method": "ping"}),
            Value::Null,
        ),
        (
            json!({"jsonrpc": "2.0", "id": [3], "method": "ping"}),
            Value::Null,
        ),
        (
            json!({"jsonrpc": "2.0", "id": true, "method": "ping"}),
            Value::Null,
        ),
        // Batches and bare values are no request.
        (
            json!([{"jsonrpc": "2.0", "id": 1, "method": "ping"}]),
            Value::Null,
        ),
        (json!("ping"), Value::Null),
        (json!(7), Value::Null),
    ] {
        assert_refused(&one(&root, &message), &id, -32600, "invalid request");
    }
    // A null id is a request, not a notification.
    assert_eq!(
        one(
            &root,
            &json!({"jsonrpc": "2.0", "id": null, "method": "ping"})
        ),
        json!({"jsonrpc": "2.0", "id": null, "result": {}})
    );
}

#[test]
fn each_documented_error_code_answers_its_case_and_echoes_the_id() {
    let root = temp("codes");
    for text in ["{not json\n", "{\"jsonrpc\": \"2.0\", \"id\": 4\n", "nul\n"] {
        let replies = transcript_raw(&root, text);
        assert_eq!(replies.len(), 1, "{text}");
        assert_refused(&replies[0], &Value::Null, -32700, "parse error");
    }
    for id in [json!(907), json!("nine-oh-seven")] {
        for (method, params, code, message) in [
            ("nope/never", json!({}), -32601, "nope/never"),
            ("Ping", json!({}), -32601, "Ping"),
            (
                "tools/call",
                json!({"name": "ledger_dispatch"}),
                -32602,
                "unknown tool: ledger_dispatch",
            ),
            (
                "tools/call",
                json!({"arguments": {}}),
                -32602,
                "missing tool name",
            ),
            ("ping", json!([1]), -32602, "params must be an object"),
            ("ping", Value::Null, -32602, "params must be an object"),
            ("resources/read", json!({"uri": 5}), -32602, "missing uri"),
            (
                "resources/read",
                json!({"uri": "report://none/today/json"}),
                -32002,
                "report://none/today/json",
            ),
            (
                "resources/read",
                json!({"uri": "file:///records.db"}),
                -32002,
                "file:///records.db",
            ),
        ] {
            let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
            assert_refused(&one(&root, &request), &id, code, message);
        }
    }
    // A built report that cannot be served is the server's failure.
    let root = report_root("codes-internal");
    let day = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
    let path = crate::report::build::file(&root, "hourly", day, "json");
    fs::create_dir_all(path).unwrap();
    let uri = "report://hourly/2026-12-17/json";
    let request =
        json!({"jsonrpc": "2.0", "id": "i", "method": "resources/read", "params": {"uri": uri}});
    assert_refused(&one(&root, &request), &json!("i"), -32603, uri);
}

/// The schema's types are checked before a tool sees its arguments.
#[test]
fn an_argument_of_the_wrong_type_is_named_with_the_type_it_needs() {
    let root = temp("argument-types");
    for (name, args, message) in [
        (
            "quota",
            json!({"agent": 1}),
            "quota: agent must be a string",
        ),
        (
            "dispatch",
            json!({"task": "T1"}),
            "dispatch: task must be an object",
        ),
        (
            "dispatch",
            json!({"task": {"id": "T1"}, "command": {"0": "x"}}),
            "dispatch: command must be an array",
        ),
        ("quota", json!({"agents": "x"}), "unknown argument agents"),
    ] {
        let request = req(6, "tools/call", json!({"name": name, "arguments": args}));
        assert_refused(&one(&root, &request), &json!(6), -32602, message);
    }
}

/// No id, no reply: not even for an unknown method or unusable params.
#[test]
fn notifications_are_never_answered() {
    let root = temp("notifications");
    let replies = transcript(
        &root,
        &[
            json!({"jsonrpc": "2.0", "method": "ping"}),
            json!({"jsonrpc": "2.0", "method": "ping", "params": [1]}),
            json!({"jsonrpc": "2.0", "method": "tools/call", "params": {"name": "nope"}}),
            json!({"jsonrpc": "2.0", "method": "nope/never"}),
            req(77, "ping", json!({})),
        ],
    );
    assert_eq!(replies, [json!({"jsonrpc": "2.0", "id": 77, "result": {}})]);
}

#[test]
fn args_take_only_root() {
    assert_eq!(parse_args(vec![]).unwrap(), crate::store::default_root());
    assert_eq!(
        parse_args(vec!["--root".into(), "x".into()]).unwrap(),
        PathBuf::from("x")
    );
    assert!(parse_args(vec!["--port".into(), "1".into()]).is_err());
    assert!(parse_args(vec!["--root".into()]).is_err());
}

#[test]
fn quota_returns_latest_cli_rows_per_window_and_filters_agent() {
    let root = temp("quota");
    let path = crate::store::ledger_db(&root);
    let db = Connection::open(&path).unwrap();
    db.execute_batch(crate::ledger::db::SCHEMA).unwrap();
    db.execute_batch(
        "INSERT INTO quota VALUES
          ('Codex','primary','2026-12-18T01:00:00Z',5,NULL,'old'),
          ('Codex','primary','2026-12-18T02:00:00Z',12.5,'2026-12-18T06:00:00Z','rollout'),
          ('Codex','secondary','2026-12-18T01:00:00Z',42,NULL,'rollout'),
          ('Grok','weekly','2026-12-18T01:00:00Z',96,NULL,'unified');
         INSERT INTO quota_dispatch VALUES
          ('Codex','secondary','2026-12-18T01:30:00Z','r','end','s','refused','m')",
    )
    .unwrap();
    drop(db);
    let before = fs::read(&path).unwrap();
    let all = body(&tool(&root, "quota", json!({})));
    assert_eq!(all.as_array().unwrap().len(), 3);
    assert_eq!(
        all[0],
        json!({
            "agent":"Codex", "window":"primary", "used_pct":12.5,
            "observed_at":"2026-12-18T02:00:00.000000000Z",
            "resets_at":"2026-12-18T06:00:00.000000000Z",
            "source":"rollout", "unavailable_since":"2026-12-18T06:00:00.000000000Z"
        })
    );
    assert_eq!(all[1]["window"], "secondary");
    assert_eq!(all[1]["resets_at"], Value::Null);
    // A failed probe has a field of its own and hides nothing.
    let failed = &all[1]["probe_failed_at"];
    assert_eq!(failed, "2026-12-18T01:30:00.000000000Z");
    assert!(all[1]["used_pct"] == 42. && all[1].get("unavailable_since").is_none());
    assert_eq!(all[2]["agent"], "Grok");
    let filtered = |agent| body(&tool(&root, "quota", json!({"agent":agent})));
    assert_eq!(filtered("cOdEx"), json!([all[0], all[1]]));
    assert_eq!(filtered("missing"), json!([]));
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn stop_run_preserves_cli_refusals_and_records_ended_once() {
    let root = agents_root("stop-refused");
    for (id, message) in [
        ("missing", "unknown run ID"),
        ("live", "wrapper lacks stop support"),
        ("done", "run already ended"),
        ("done", "run already ended"),
    ] {
        let result = tool(&root, "stop_run", json!({"run_id":id}));
        assert_eq!(result["isError"], true);
        assert_eq!(body(&result), json!({"error":message}));
    }
    let log = fs::read_to_string(root.join("logs/done/actions.jsonl")).unwrap();
    assert_eq!(log.matches("already_ended").count(), 1);
}

#[test]
fn stop_run_requests_and_waits_for_wrapper_acknowledgement() {
    use std::io::Write as _;
    use std::time::{Duration, Instant};
    let root = temp("stop-live");
    let dir = root.join("logs/nested/run");
    fs::create_dir_all(&dir).unwrap();
    let log = dir.join("actions.jsonl");
    fs::write(
        &log,
        concat!(
            r#"{"schema":1,"type":"start","run_id":"r","control":42}"#,
            "\n"
        ),
    )
    .unwrap();
    let marker = dir.join(".aeon-stop-42");
    std::thread::scope(|scope| {
        let call = scope.spawn(|| tool(&root, "stop_run", json!({"run_id":"r"})));
        let until = Instant::now() + Duration::from_secs(5);
        while !marker.exists() && !call.is_finished() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(fs::read(&marker).unwrap(), std::process::id().to_le_bytes());
        let mut file = fs::OpenOptions::new().append(true).open(log).unwrap();
        for event in [
            json!({"schema":1,"type":"stop","run_id":"r","outcome":"graceful"}),
            json!({"schema":1,"type":"end","run_id":"r","stopped":true,"duration_ms":123}),
        ] {
            writeln!(file, "{event}").unwrap();
        }
        let result = call.join().unwrap();
        assert_eq!(result["isError"], false);
        assert_eq!(body(&result), json!({"run_id":"r","stopped":true}));
    });
    assert!(!marker.exists());
}

#[test]
fn runs_matches_cli_without_recording_flags() {
    let root = temp("runs-cli-flags");
    let logs = root.join("logs");
    let dir = logs.join("finished");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("actions.jsonl"),
        concat!(
            r#"{"schema":1,"run_id":"r","type":"start","ts":"2026-01-01T00:00:00Z","agent":"Codex"}"#,
            "\n",
            r#"{"schema":1,"run_id":"r","type":"end","duration_ms":1000,"exit_code":1,"timed_out":true}"#,
            "\n"
        ),
    )
    .unwrap();
    let rows = body(&tool(&root, "runs", json!({})));
    assert!(!dir.join("flags.jsonl").exists());
    assert_eq!(rows[0]["flags"], json!(["timed_out"]), "{rows}");
    let mut cli = Vec::new();
    let machine = crate::run::condition::machine().unwrap();
    crate::run::supervise::runs_on(&logs, &root, None, Some(&machine), &mut cli).unwrap();
    assert_eq!(rows, serde_json::from_slice::<Value>(&cli).unwrap());
    assert!(dir.join("flags.jsonl").exists());
}

#[test]
fn runs_says_which_run_no_process_carries() {
    let root = temp("runs-lost");
    let dir = root.join("logs/open");
    fs::create_dir_all(&dir).unwrap();
    // This process's number with another start: whoever had it is gone.
    let start = json!({"schema": 1, "run_id": "r", "type": "start",
        "ts": "2026-01-01T00:00:00Z", "agent": "Codex",
        "wrapper": {"pid": std::process::id(), "started": 1}});
    fs::write(dir.join("actions.jsonl"), format!("{start}\n")).unwrap();
    let rows = body(&tool(&root, "runs", json!({})));
    assert_eq!(rows[0]["state"], "lost", "{rows}");
    assert_eq!(rows[0]["zombie"]["condition"], "lost");
}

#[test]
fn bench_results_selects_latest_report_row_per_agent() {
    let root = temp("bench-results");
    assert_eq!(body(&tool(&root, "bench_results", json!({}))), json!([]));
    for (agent, model, timestamp) in [
        ("Codex", "z", 10),
        ("Grok", "a", 15),
        ("Grok", "b", 20),
        ("Codex", "a", 30),
    ] {
        let dir = crate::store::bench(&root).join(format!("bench-{timestamp}"));
        fs::create_dir_all(&dir).unwrap();
        let result = json!({
            "suite":"core", "version":1, "agent":agent, "model":model,
            "timestamp":timestamp, "trials":1,
            "attempts":[{"task":"one", "trial":1, "pass":true}]
        });
        fs::write(dir.join("result.json"), result.to_string()).unwrap();
    }
    let rows = body(&tool(&root, "bench_results", json!({})));
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert_eq!(rows[0]["agent"], "Codex");
    assert_eq!(rows[0]["last_run"], 30);
    assert_eq!(rows[0]["all"]["pass@1"]["median"], 1.0);
    assert_eq!(rows[1]["agent"], "Grok");
    assert_eq!(rows[1]["last_run"], 20);
}

/// Fixture root: run logs, ledger jsonl, planning queues, a market file.
fn agents_root(name: &str) -> crate::scratch::Scratch {
    use std::io::Write as _;
    let root = temp(name);
    let now = crate::clock::now().to_rfc3339();
    for (id, agent, end) in [
        ("live", "Codex", false),
        ("done", "Grok", true),
        ("old", "Codex", true),
    ] {
        let dir = root.join("logs").join(id);
        fs::create_dir_all(&dir).unwrap();
        let mut f = fs::File::create(dir.join("actions.jsonl")).unwrap();
        let mut events =
            vec![json!({"type":"start","ts":now,"agent":agent,"task":format!("T{id}")})];
        if end {
            events.push(json!({"type":"end","exit_code":1,"duration_ms":1000}));
        }
        for mut e in events {
            e["schema"] = json!(1);
            e["run_id"] = json!(id);
            writeln!(f, "{e}").unwrap();
        }
    }
    fs::create_dir_all(crate::store::ledger_dir(&root)).unwrap();
    fs::write(
        crate::store::ledger_dir(&root).join("2026-12-01.jsonl"),
        [
            json!({"event":"start","agent":"Codex","task":"T1","run_id":"a","ts":"2026-12-01T00:00:00Z"}),
            json!({"event":"end","agent":"Codex","task":"T1","run_id":"a","ts":"2026-12-01T01:00:00Z","exit":0}),
            json!({"event":"start","agent":"Grok","task":"T2","run_id":"b","ts":"2026-12-05T00:00:00Z"}),
            json!({"event":"start","agent":"Codex","task":"T3","run_id":"c","ts":"2026-12-09T00:00:00Z"}),
        ]
        .iter()
        .map(|l| format!("{l}\n"))
        .collect::<String>(),
    )
    .unwrap();
    let q = crate::store::tasks(&root);
    fs::create_dir_all(q.join("briefs")).unwrap();
    fs::write(q.join("Codex.json"), r#"[{"task":"T10","agent":"Codex"}]"#).unwrap();
    fs::write(
        q.join("Codex.started.json"),
        r#"[{"task":"T11","agent":"Codex"},{"task":"T12","agent":"Codex"}]"#,
    )
    .unwrap();
    fs::write(q.join("Codex.T12.pid"), "4242\n").unwrap();
    fs::write(q.join("Grok.json"), r#"[{"task":"T20","agent":"Grok"}]"#).unwrap();
    fs::write(q.join("plan.json"), r#"{"not":"a queue"}"#).unwrap();
    fs::write(
        q.join("Codex.done.json"),
        r#"[{"task":"T99","agent":"Codex"}]"#,
    )
    .unwrap();
    fs::write(q.join("needs.json"), r#"{"not":"a queue"}"#).unwrap();
    root
}

#[test]
fn agent_status_groups_live_runs_by_agent() {
    let root = agents_root("status");
    let all = body(&tool(&root, "agent_status", json!({})));
    let codex = &all["agents"]["Codex"];
    assert_eq!(codex["states"]["running"], 1);
    assert_eq!(codex["active"].as_array().unwrap().len(), 1);
    assert_eq!(codex["active"][0]["run_id"], "live");
    assert_eq!(all["agents"]["Grok"]["active"], json!([]));
    assert_eq!(
        codex["states"]
            .as_object()
            .unwrap()
            .values()
            .map(|v| v.as_u64().unwrap())
            .sum::<u64>(),
        2
    );
    let one = body(&tool(&root, "agent_status", json!({"agent": "grok"})));
    assert_eq!(
        one["agents"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["Grok"]
    );
    let none = body(&tool(&root, "agent_status", json!({"agent": "Nobody"})));
    assert_eq!(none, json!({"agents": {}}));
    let empty = body(&tool(&temp("status-empty"), "agent_status", json!({})));
    assert_eq!(empty, json!({"agents": {}}));
}

#[test]
fn agent_runs_filter_by_agent_task_and_since() {
    let root = agents_root("runs");
    let ids = |args: Value| -> Vec<String> {
        body(&tool(&root, "agent_runs", args))["runs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["run_id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(ids(json!({})), ["a", "b", "c"]);
    assert_eq!(ids(json!({"agent": "codex"})), ["a", "c"]);
    assert_eq!(ids(json!({"task": "T2"})), ["b"]);
    assert_eq!(ids(json!({"since": "2026-12-05T00:00:00Z"})), ["b", "c"]);
    assert_eq!(
        ids(json!({"agent": "Codex", "since": "2026-12-02T00:00:00Z"})),
        ["c"]
    );
    assert!(ids(json!({"agent": "Nobody"})).is_empty());
    let a = body(&tool(&root, "agent_runs", json!({"task": "T1"})));
    assert_eq!(a["runs"][0]["ts"], "2026-12-01T00:00:00+00:00");
    assert_eq!(a["runs"][0]["stages"]["end"]["exit"], 0);
    let bad = tool(&root, "agent_runs", json!({"since": "yesterday"}));
    assert_eq!(bad["isError"], true);
}

#[test]
fn queues_mark_queued_started_and_running() {
    let root = agents_root("queues");
    let rows = body(&tool(&root, "queues", json!({})))["rows"].clone();
    let got: Vec<(String, String)> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["task"].as_str().unwrap().into(),
                r["state"].as_str().unwrap().into(),
            )
        })
        .collect();
    let want = [
        ("T10", "queued"),
        ("T11", "started"),
        ("T12", "running"),
        ("T20", "queued"),
    ];
    assert_eq!(got, want.map(|(a, b)| (a.to_owned(), b.to_owned())));
    assert_eq!(rows[2]["pid"], 4242);
    assert_eq!(rows[3]["queue"], "Grok");
    let running = body(&tool(
        &root,
        "queues",
        json!({"agent": "codex", "state": "running"}),
    ));
    assert_eq!(running["rows"].as_array().unwrap().len(), 1);
    let none = body(&tool(&root, "queues", json!({"agent": "Nobody"})));
    assert_eq!(none, json!({"rows": []}));
    let bad = tool(&root, "queues", json!({"state": "lost"}));
    assert_eq!(bad["isError"], true);
}

#[test]
fn profile_is_the_cli_document() {
    let root = agents_root("profile");
    let inp = crate::profile::Inputs {
        ledger: crate::store::ledger_dir(&root),
        benchmarks: crate::store::benchmarks(&root),
    };
    assert_eq!(
        body(&tool(&root, "profile", json!({}))),
        crate::profile::build(&inp, None).unwrap()
    );
    let none = body(&tool(&root, "profile", json!({"agent": "Nobody"})));
    assert_eq!(none, crate::profile::build(&inp, Some("Nobody")).unwrap());
    assert_eq!(none["profiles"], json!([]));
}

#[test]
fn market_reads_the_basket_and_source_dates_without_fetching() {
    let root = temp("market");
    let brief = crate::store::market_dir(&root);
    let saved = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/market/basket");
    crate::market::execute(
        ["refresh", "--offline", "--date", "2026-01-28", "--saved"]
            .iter()
            .map(Into::into)
            .chain([
                saved.into_os_string(),
                "--root".into(),
                brief.clone().into_os_string(),
            ])
            .collect(),
    )
    .unwrap();
    let before = fs::read(brief.join("prices.json")).unwrap();
    let m = body(&tool(&root, "market", json!({})));
    assert_eq!(m["date"], "2026-01-28");
    assert_eq!(m["basket"]["as_of"], "2026-01-28");
    assert_eq!(m["standard_price_per_task"], m["basket"]["P_std"]);
    assert!(!m["sources"].as_object().unwrap().is_empty());
    for (_, s) in m["sources"].as_object().unwrap() {
        assert_eq!(s["fetched"], "2026-01-28");
    }
    assert_eq!(fs::read(brief.join("prices.json")).unwrap(), before);
    let missing = tool(&temp("market-empty"), "market", json!({}));
    assert_eq!(missing["isError"], true);
}

#[test]
fn new_tools_validate_argument_schemas() {
    let root = agents_root("schema");
    for (name, args) in [
        ("agent_status", json!({"agent": 3})),
        ("agent_runs", json!({"since": true})),
        ("queues", json!({"state": ["queued"]})),
        ("profile", json!({"agent": null})),
        ("market", json!({"agent": "Codex"})),
        ("runs", json!({"root": "elsewhere"})),
        ("runs", Value::Null),
        ("quota", json!({"agent": 1})),
        ("stop_run", json!({})),
        ("stop_run", json!({"run_id": 42})),
        ("stop_run", json!({"run_id": ""})),
        ("stop_run", json!({"run_id": "--root"})),
        ("stop_run", json!({"run_id": "bad\nid"})),
        ("stop_run", json!({"run_id": "x".repeat(257)})),
        ("stop_run", json!({"run_id": "live", "root": "elsewhere"})),
        ("bench_results", json!([])),
        ("bench_results", json!({"root": "elsewhere"})),
        ("agent_runs", json!({"model": "x"})),
        ("dispatch", json!({})),
        ("dispatch", json!({"task": {"id": "T1"}})),
        (
            "dispatch",
            json!({"task": {"id": "T 1", "metadata": {"liminal.agent": "A"}}, "command": ["x"]}),
        ),
        (
            "dispatch",
            json!({"task": {"id": "T1", "metadata": {"liminal.agent": "A", "liminal.role": "nap"}}, "command": ["x"]}),
        ),
        (
            "dispatch",
            json!({"task": {"id": "T1", "metadata": {"liminal.agent": "A"}}, "command": "x"}),
        ),
        ("event", json!({"task": "T1"})),
        ("event", json!({"type": "change.merged"})),
        ("event", json!({"type": "change.deleted", "task": "T1"})),
        ("event", json!({"type": "change.abandoned", "task": "T1"})),
        (
            "event",
            json!({"type": "testcaserun.finished", "task": "T1", "outcome": "meh"}),
        ),
        ("event", json!({"type": "change.merged", "task": "T 1"})),
        ("card", json!({"x": 1})),
        ("report", json!({"name": 7})),
        ("report", json!({"name": "hourly", "day": 20261217})),
        ("report", json!({"name": "hourly", "day": null})),
        ("report", json!({"name": "hourly", "format": false})),
    ] {
        let r = transcript(
            &root,
            &[req(
                1,
                "tools/call",
                json!({"name": name, "arguments": args}),
            )],
        );
        assert_eq!(r[0]["error"]["code"], INVALID_PARAMS, "{name} {args}");
    }
}

/// Aeon places no work: a task without an agent is refused by name, however
/// its command arrives, and nothing is written under ROOT.
#[test]
fn dispatch_refuses_a_task_without_an_agent_before_making_a_log_dir() {
    let root = temp("agentless");
    for args in [
        json!({"task": {"id": "T1::Zeta"}}),
        json!({"task": {"id": "T1::Zeta"}, "command": ["x"]}),
        json!({"task": {"id": "T1::Zeta", "metadata": null}, "command": ["x"]}),
        json!({"task": {"task": {"id": "T1::Zeta"}}, "command": ["x"]}),
        json!({"task": {"id": "T1::Zeta", "metadata": {"liminal.command": ["x"]}}}),
    ] {
        let message = "dispatch: task T1 names no agent: set liminal.agent";
        let request = req(
            1,
            "tools/call",
            json!({"name": "dispatch", "arguments": args}),
        );
        assert_refused(&one(&root, &request), &json!(1), INVALID_PARAMS, message);
        // The function the dispatch node calls refuses the same way.
        let err = protocol::dispatch(&root, args.as_object().unwrap()).unwrap_err();
        assert!(err.contains(message), "{err}");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0, "{args}");
    }
    // A blank agent is no agent.
    for agent in ["", "  "] {
        let args = json!({"task": {"id": "T1::Zeta", "metadata": {"liminal.agent": agent}}, "command": ["x"]});
        let err = protocol::check_dispatch(args.as_object().unwrap()).unwrap_err();
        assert!(err.contains("names no agent"), "{err}");
    }
}

/// The user's list of projects holds here too.
#[test]
fn dispatch_and_event_refuse_a_project_that_is_not_listed() {
    let state = temp("listed");
    let root = temp("listed-root");
    fs::create_dir_all(crate::store::config_dir(&state)).unwrap();
    fs::write(crate::store::config(&state, "projects"), "Website\n").unwrap();
    let args = json!({"task": {"id": "T1::Shop", "metadata": {"liminal.agent": "Codex"}}, "command": ["x"]});
    let err = protocol::dispatch_known(&root, &state, args.as_object().unwrap()).unwrap_err();
    assert!(err.contains("unknown project") && err.contains("Website"));
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    let event = |task: &str| {
        let args = json!({"type": "change.merged", "task": task});
        let clock = Box::new(|| "2026-12-22T00:00:00.000Z".to_owned());
        protocol::event(args.as_object().unwrap(), &state, Vec::new(), clock)
    };
    assert!(event("T1::Shop").unwrap_err().contains("unknown project"));
    assert_eq!(event("T1::website").unwrap()["lmproject"], "Website");
}

/// `command` reaches the task in each form the task may take.
#[test]
fn dispatch_command_becomes_the_tasks_metadata() {
    let named = json!({"id": "T1::Zeta", "metadata": {"liminal.agent": "Codex"}});
    for task in [named.clone(), json!({"task": named})] {
        let args = json!({"task": task, "command": ["x", "y"]});
        let (task, run_id, log_dir) =
            protocol::check_dispatch(args.as_object().unwrap()).expect("a run");
        assert_eq!(task.meta_list("liminal.command"), ["x", "y"]);
        assert_eq!(task.meta("liminal.run"), Some(run_id.as_str()));
        assert_eq!(log_dir, Path::new("logs").join(&run_id));
    }
}

/// The hourly fixture root of the report tests, with an older page for 2026-12-17.
fn report_root(name: &str) -> crate::scratch::Scratch {
    let root = temp(name);
    crate::scratch::copy_tree(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src/report/fixtures/hourly"),
        &root,
    );
    fs::write(
        crate::store::reports(&root).join("2026-12-17.html"),
        "<html>brief 17</html>",
    )
    .unwrap();
    root
}

#[test]
fn report_resources_read_back_what_build_wrote() {
    let root = report_root("report-res");
    let day = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
    let built = crate::report::build::build("hourly", &root, Some(day)).unwrap();
    let on_disk: Value = serde_json::from_str(&fs::read_to_string(&built.json).unwrap()).unwrap();
    let r = transcript(
        &root,
        &[
            req(1, "resources/list", json!({})),
            req(
                2,
                "resources/read",
                json!({"uri": "report://hourly/2026-12-17/json"}),
            ),
            req(
                3,
                "resources/read",
                json!({"uri": "report://hourly/2026-12-17/html"}),
            ),
            req(
                4,
                "resources/read",
                json!({"uri": "report://hourly/today/json"}),
            ),
            req(
                5,
                "resources/read",
                json!({"uri": "report://hourly/2026-12-16/json"}),
            ),
            req(
                6,
                "resources/read",
                json!({"uri": "report://nope/2026-12-17/json"}),
            ),
        ],
    );
    let uris: Vec<&str> = r[0]["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["uri"].as_str().unwrap())
        .collect();
    assert!(uris.contains(&"report://hourly/2026-12-17/json"));
    assert!(uris.contains(&"report://hourly/2026-12-17/html"));
    let c = &r[1]["result"]["contents"][0];
    assert_eq!(c["mimeType"], "application/json");
    let read: Value = serde_json::from_str(c["text"].as_str().unwrap()).unwrap();
    assert_eq!(read, on_disk);
    let h = &r[2]["result"]["contents"][0];
    assert_eq!(h["mimeType"], "text/html");
    let page = fs::read_to_string(built.html.unwrap()).unwrap();
    assert!(page.contains("<h1>Productivity Monitor</h1>"));
    assert_eq!(h["text"], page);
    let today: Value =
        serde_json::from_str(r[3]["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(today["schema_version"], 1);
    for (i, id) in [(4, 5), (5, 6)] {
        assert_eq!(r[i]["id"], id);
        assert_eq!(r[i]["error"]["code"], RESOURCE_NOT_FOUND, "{}", r[i]);
    }
}

#[test]
fn report_today_html() {
    let root = report_root("report-today-html");
    let day = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
    let uri = "report://hourly/today/html";
    // nothing built for today: -32002
    let e = super::reports::read_on(&root, uri, day).unwrap_err();
    assert_eq!(e.0, RESOURCE_NOT_FOUND);
    crate::report::build::build("hourly", &root, Some(day)).unwrap();
    let path = crate::report::build::file(&root, "hourly", day, "html");
    fs::write(&path, "<html>today</html>").unwrap();
    let r = super::reports::read_on(&root, uri, day).unwrap();
    assert_eq!(r["contents"][0]["mimeType"], "text/html");
    assert_eq!(r["contents"][0]["text"], "<html>today</html>");
    assert_eq!(r["contents"][0]["uri"], uri);
    // another day's build is not today's
    let next = day.succ_opt().unwrap();
    assert_eq!(
        super::reports::read_on(&root, uri, next).unwrap_err().0,
        RESOURCE_NOT_FOUND
    );
    assert_eq!(
        super::reports::read_on(&root, "report://nope/today/html", day)
            .unwrap_err()
            .0,
        RESOURCE_NOT_FOUND
    );
}

#[test]
fn report_tools() {
    let root = report_root("report-tool");
    let day = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
    crate::report::build::build("hourly", &root, Some(day)).unwrap();
    // A built file is served as written, not recomputed.
    let path = crate::report::build::file(&root, "hourly", day, "json");
    fs::write(&path, "{\"marker\":1}\n").unwrap();
    let list = body(&tool(&root, "report_list", json!({})));
    assert_eq!(list["reports"][0]["name"], "hourly");
    assert_eq!(list["reports"][0]["built"]["json"], json!(["2026-12-17"]));
    assert_eq!(list["reports"][0]["built"]["html"], json!(["2026-12-17"]));
    assert_eq!(list["reports"][1]["built"]["json"], json!([]));
    let j = body(&tool(
        &root,
        "report",
        json!({"name": "hourly", "day": "2026-12-17"}),
    ));
    assert_eq!(j, json!({"marker": 1}));
    // Not built: computed, as `aeon report hourly json --day`.
    let j = body(&tool(
        &root,
        "report",
        json!({"name": "hourly", "day": "2026-12-16"}),
    ));
    let d16 = NaiveDate::from_ymd_opt(2026, 12, 16);
    use crate::report::Report;
    assert_eq!(j, crate::report::hourly::Hourly.data(&root, d16).unwrap());
    let h = tool(
        &root,
        "report",
        json!({"name": "hourly", "day": "2026-12-17", "format": "html"}),
    );
    let page = fs::read_to_string(path.with_extension("html")).unwrap();
    assert!(page.contains("2026-12-18T00:00:00Z"));
    assert_eq!(h["content"][0]["text"], page);
    // The built page too is served as written.
    fs::write(path.with_extension("html"), "<p>as built</p>").unwrap();
    let h = tool(
        &root,
        "report",
        json!({"name": "hourly", "day": "2026-12-17", "format": "html"}),
    );
    assert_eq!(h["content"][0]["text"], "<p>as built</p>");
    assert_eq!(h["isError"], false);
    // Without a built page the tool renders the requested day on demand.
    let h = tool(
        &root,
        "report",
        json!({"name": "hourly", "day": "2026-12-16", "format": "html"}),
    );
    assert_eq!(
        h["content"][0]["text"],
        crate::report::hourly::Hourly.html(&j).unwrap()
    );
    let r = transcript(
        &root,
        &[
            req(
                1,
                "tools/call",
                json!({"name": "report", "arguments": {"name": "nope"}}),
            ),
            req(
                2,
                "tools/call",
                json!({"name": "report",
                "arguments": {"name": "ledger", "day": "2026-12-15", "format": "html"}}),
            ),
            req(
                3,
                "tools/call",
                json!({"name": "report",
                "arguments": {"name": "hourly", "format": "pdf"}}),
            ),
            req(
                4,
                "tools/call",
                json!({"name": "report",
                "arguments": {"name": "hourly", "day": "17/12"}}),
            ),
            req(5, "tools/call", json!({"name": "report", "arguments": {}})),
        ],
    );
    for v in &r {
        assert_eq!(v["error"]["code"], INVALID_PARAMS, "{v}");
    }
}

#[test]
fn report_today_is_the_default_day_and_a_report_without_a_page_says_so() {
    let root = built("report-no-page");
    let named = tool(&root, "report", json!({"name": "ledger", "day": "today"}));
    assert_eq!(named["isError"], false, "{named}");
    assert_eq!(body(&named), report::report(&root).unwrap());
    assert_eq!(named, tool(&root, "report", json!({"name": "ledger"})));
    for (args, day) in [
        (json!({"name": "ledger", "format": "html"}), "today"),
        (
            json!({"name": "ledger", "format": "html", "day": "2026-12-15"}),
            "2026-12-15",
        ),
    ] {
        let request = req(
            3,
            "tools/call",
            json!({"name": "report", "arguments": args}),
        );
        let message = format!("report ledger: no HTML for {day}");
        assert_refused(&one(&root, &request), &json!(3), -32602, &message);
    }
}

/// A built report that exists but cannot be served is its own error,
/// for the resource and for the tool, never not-found or a recompute.
#[test]
fn unservable_built_reports_are_errors_not_missing() {
    use super::reports::{MAX_BUILT, read_on};
    let day = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
    type Make = fn(&Path);
    let cases: [(&str, Make); 3] = [
        ("oversize", |p| {
            fs::write(p, vec![b' '; MAX_BUILT as usize + 1]).unwrap()
        }),
        ("utf8", |p| fs::write(p, [b'{', 0xff, 0xfe, b'}']).unwrap()),
        ("dir", |p| fs::create_dir_all(p).unwrap()),
    ];
    for (label, make) in cases {
        for ext in ["json", "html"] {
            let root = report_root(&format!("unservable-{label}-{ext}"));
            let path = crate::report::build::file(&root, "hourly", day, ext);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            make(&path);
            let uri = format!("report://hourly/2026-12-17/{ext}");
            let e = read_on(&root, &uri, day).unwrap_err();
            assert_eq!(e.0, INTERNAL_ERROR, "{label} {ext}: {e:?}");
            assert!(e.1.contains("hourly 2026-12-17"), "{label}: {}", e.1);
            if ext == "html" {
                let today = read_on(&root, "report://hourly/today/html", day).unwrap_err();
                assert_eq!(today.0, INTERNAL_ERROR, "{label} today");
            }
            let args = json!({"name": "hourly", "day": "2026-12-17", "format": ext});
            let r = super::reports::tool(&root, args.as_object().unwrap()).unwrap();
            assert_eq!(r["isError"], true, "{label} {ext}: {r}");
            let text = r["content"][0]["text"].as_str().unwrap();
            assert!(text.contains("built report hourly 2026-12-17"), "{text}");
        }
    }
}

/// A file at the bound is served whole; a missing one stays not-found.
#[test]
fn built_reports_at_the_bound_and_missing() {
    use super::reports::{MAX_BUILT, read_built};
    let root = temp("built-bound");
    let path = root.join("x.html");
    assert_eq!(read_built(&path), Ok(None));
    fs::write(&path, vec![b'a'; MAX_BUILT as usize]).unwrap();
    assert_eq!(
        read_built(&path).unwrap().unwrap().len(),
        MAX_BUILT as usize
    );
    let day = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
    let report = report_root("built-missing");
    let e = super::reports::read_on(&report, "report://hourly/2026-12-17/json", day);
    assert_eq!(e.unwrap_err().0, RESOURCE_NOT_FOUND);
}

/// A row that is not an object is named and left out; the rows around it, the
/// other queue files and the server itself carry on.
#[test]
fn queues_name_a_row_that_is_not_an_object_and_keep_the_rest() {
    let root = agents_root("queues-bad-row");
    let good = body(&tool(&root, "queues", json!({})))["rows"].clone();
    let q = crate::store::tasks(&root);
    for row in ["17", "null", "true", "\"T1\"", "[1]"] {
        fs::write(
            q.join("Codex.json"),
            format!(r#"[{row},{{"task":"T10","agent":"Codex"}}]"#),
        )
        .unwrap();
        fs::write(q.join("Alpha.started.json"), format!("[{row}]")).unwrap();
        let r = transcript(
            &root,
            &[
                req(1, "tools/call", json!({"name": "queues"})),
                req(2, "ping", json!({})),
            ],
        );
        assert_eq!(r.len(), 2, "{row}");
        assert_eq!(r[0]["result"]["isError"], false, "{row}");
        assert_eq!(
            body(&r[0]["result"]),
            json!({"rows": good, "skipped": [
                {"file": "Alpha.started.json", "row": 1},
                {"file": "Codex.json", "row": 1},
            ]}),
            "{row}"
        );
        assert_eq!(r[1]["result"], json!({}));
    }
}

/// Every JSON value of `v`, `v` itself first, as JSON pointers.
fn pointers(v: &Value, at: String, out: &mut Vec<String>) {
    out.push(at.clone());
    match v {
        Value::Object(m) => {
            for (k, v) in m {
                let k = k.replace('~', "~0").replace('/', "~1");
                pointers(v, format!("{at}/{k}"), out);
            }
        }
        Value::Array(a) => {
            for (i, v) in a.iter().enumerate() {
                pointers(v, format!("{at}/{i}"), out);
            }
        }
        _ => {}
    }
}

/// Whatever JSON value stands where a state file holds another one, each
/// reading tool answers (a result or an error) and the server goes on.
#[test]
fn a_wrong_value_in_a_state_file_never_ends_the_server() {
    let root = agents_root("wrong-values");
    crate::scratch::copy_tree(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/market/benchmarks"),
        &crate::store::benchmarks(&root),
    );
    let mut files = vec![
        (
            crate::store::tasks(&root).join("Codex.started.json"),
            "queues",
            json!([{"task": "T11", "agent": "Codex"}]),
        ),
        (
            crate::store::bench(&root).join("bench-10/result.json"),
            "bench_results",
            json!({"suite": "core", "version": 1, "agent": "Codex", "model": "z",
                "timestamp": 10, "trials": 1, "error": null, "void": null,
                "attempts": [{"task": "one", "trial": 1, "pass": true, "skills": ["parsing"],
                    "tokens_in": 1, "tokens_out": 2, "wall_minutes": 1.5}]}),
        ),
        (
            crate::store::market_dir(&root).join("prices.json"),
            "market",
            json!({"schema": 1, "source": "aeon", "date": "2026-02-03",
                "standard_price_per_task": 1, "basket": {"members": [{"weight": 1}]},
                "sources": [{"source": "one", "url": "u", "accepted": 1, "flags": ["stale"]}]}),
        ),
        (
            root.join(crate::prompt::ab::STATE),
            "tuning",
            json!({"agents": {"Codex": {"model": "z", "gains": {"z": {"kp": 1}},
                "pid": {"z": {"level": 1}}, "tune": {"status": "stuck"}, "winners": {}}}}),
        ),
    ];
    for (dir, name) in [("metr", "2026-01-04"), ("terminal_bench", "2026-01-04")] {
        let path = crate::store::benchmarks(&root).join(format!("{dir}/{name}.json"));
        let whole = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        files.push((path, "profile", whole));
    }
    let tools = [
        "agent_status",
        "agent_runs",
        "queues",
        "profile",
        "market",
        "runs",
        "bench_results",
        "tuning",
        "quota",
    ];
    let answers = |what: &str| {
        let calls: Vec<Value> = tools
            .iter()
            .map(|name| req(1, "tools/call", json!({"name": name})))
            .collect();
        let replies = transcript(&root, &calls);
        assert_eq!(replies.len(), tools.len(), "{what}");
        let mut failed = Vec::new();
        for (name, reply) in tools.iter().zip(&replies) {
            let result = &reply["result"];
            assert!(result["isError"].is_boolean(), "{what}: {name}: {reply}");
            body(result);
            if result["isError"] == true {
                failed.push(*name);
            }
        }
        failed
    };
    for (path, _, whole) in &files {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, whole.to_string()).unwrap();
    }
    assert!(answers("as written").is_empty());
    for (path, reader, whole) in &files {
        let mut places = Vec::new();
        pointers(whole, String::new(), &mut places);
        for place in &places {
            for wrong in [json!(17), Value::Null, json!("x"), json!([17]), json!({})] {
                let mut doc = whole.clone();
                *doc.pointer_mut(place).unwrap() = wrong;
                fs::write(path, doc.to_string()).unwrap();
                let what = format!("{} {place}: {doc}", path.display());
                // Only the tool over this file may say that it cannot be read.
                for name in answers(&what) {
                    assert!(name == *reader || name == "profile", "{what}: {name}");
                }
            }
        }
        fs::write(path, whole.to_string()).unwrap();
    }
    // JSON Lines files: the run logs and the records.
    for path in [
        root.join("logs/done/actions.jsonl"),
        crate::store::ledger_dir(&root).join("2026-12-01.jsonl"),
    ] {
        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let whole = Value::Array(lines);
        let mut places = Vec::new();
        pointers(&whole, String::new(), &mut places);
        for place in &places[1..] {
            for wrong in [json!(17), Value::Null, json!("x"), json!([17]), json!({})] {
                let mut doc = whole.clone();
                *doc.pointer_mut(place).unwrap() = wrong;
                let lines: String = doc
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|l| format!("{l}\n"))
                    .collect();
                fs::write(&path, &lines).unwrap();
                let what = format!("{} {place}: {lines}", path.display());
                assert!(answers(&what).is_empty(), "{what}");
            }
        }
        fs::write(&path, text).unwrap();
    }
}

/// The texts a client reads name the files the tools open and every tool
/// that changes something.
#[test]
fn texts_name_the_real_files_and_the_writers() {
    let root = temp("texts");
    let r = transcript(
        &root,
        &[
            req(1, "initialize", json!({})),
            req(2, "tools/list", json!({})),
        ],
    );
    let tools = r[1]["result"]["tools"].as_array().unwrap();
    let at = Path::new("ROOT");
    let under = |p: PathBuf| p.to_str().unwrap().replace('\\', "/");
    let db = under(crate::store::ledger_db(at));
    for (name, path) in [
        ("ledger_report", db.clone()),
        ("ledger_cost", db.clone()),
        ("ledger_survival", db.clone()),
        ("quota", db),
        ("bench_results", under(crate::store::bench(at))),
        (
            "agent_runs",
            under(crate::store::ledger_dir(at)) + "/*.jsonl",
        ),
    ] {
        let tool = tools.iter().find(|t| t["name"] == name).unwrap();
        let text = tool["description"].as_str().unwrap();
        // The first ROOT path is the one the tool reads; another is a fallback.
        let first = text
            .split_whitespace()
            .map(|w| w.trim_matches(['(', ')', ',', '.', ':']))
            .find(|w| w.starts_with("ROOT/"));
        assert_eq!(first, Some(path.as_str()), "{name}: {text}");
    }
    let instructions = r[0]["result"]["instructions"].as_str().unwrap();
    for t in tools {
        let name = t["name"].as_str().unwrap();
        let named = instructions
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .any(|w| w == name);
        assert_eq!(
            named,
            t["annotations"]["readOnlyHint"] == false,
            "{name}: {instructions}"
        );
    }
}

#[test]
fn queues_refuse_an_oversize_queue_file_and_a_queue_directory() {
    let root = agents_root("queues-bounded");
    let path = crate::store::tasks(&root).join("Big.json");
    fs::write(
        &path,
        format!("[]{}", " ".repeat(crate::bounded::STATE_MAX as usize)),
    )
    .unwrap();
    let out = tool(&root, "queues", json!({}));
    assert_eq!(out["isError"], true, "{out}");
    assert!(out.to_string().contains("over"), "{out}");
    fs::remove_file(&path).unwrap();
    fs::create_dir(crate::store::tasks(&root).join("Dir.json")).unwrap();
    let out = tool(&root, "queues", json!({}));
    assert_eq!(out["isError"], true, "{out}");
}

#[test]
fn agents_tools_enrol_in_aeons_own_home() {
    let home = temp("agents-home");
    let mut args = serde_json::Map::new();
    args.insert("name".into(), json!("GLM-OR"));
    args.insert("host".into(), json!("openrouter"));
    args.insert("pairs".into(), json!({"z-ai/glm-5": ["none"]}));
    agents_tool(&home, "agents_add", &args).unwrap();
    assert!(agents_tool(&home, "agents_add", &args).is_err());
    let list = agents_tool(&home, "agents_list", &serde_json::Map::new()).unwrap();
    assert_eq!(list["GLM-OR"]["source"], "enrolled");
    assert_eq!(list["GLM-OR"]["pairs"]["z-ai/glm-5"], json!(["none"]));
    assert!(home.join("agents.json").is_file());
    agents_tool(&home, "agents_remove", &args).unwrap();
    let list = agents_tool(&home, "agents_list", &serde_json::Map::new()).unwrap();
    assert!(list.get("GLM-OR").is_none());
    let tools = tools();
    for t in ["agents_list", "agents_add", "agents_set", "agents_remove"] {
        assert!(tools.iter().any(|v| v["name"] == t), "{t}");
    }
}

#[test]
fn queues_name_a_file_that_is_not_a_list_and_keep_the_rest() {
    let root = agents_root("queues-bad-file");
    let good = body(&tool(&root, "queues", json!({})))["rows"].clone();
    for text in ["{bad", "", "{}", "17"] {
        fs::write(crate::store::tasks(&root).join("Broken.json"), text).unwrap();
        let r = tool(&root, "queues", json!({}));
        assert_eq!(r["isError"], false, "{text}");
        let doc = body(&r);
        assert_eq!(doc["rows"], good, "{text}");
        assert_eq!(doc["skipped"].as_array().unwrap().len(), 1, "{text}");
        assert_eq!(doc["skipped"][0]["file"], "Broken.json");
        assert!(!doc["skipped"][0]["error"].as_str().unwrap().is_empty());
    }
}

/// A damaged state file is an error that says which file it is.
#[test]
fn damaged_state_files_are_named() {
    let root = temp("damaged");
    for dir in [
        crate::store::market_dir(&root),
        crate::store::ledger_dir(&root),
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(crate::store::market_prices(&root), "{bad").unwrap();
    fs::write(crate::store::ledger_db(&root), "no database at all").unwrap();
    fs::write(root.join("agents.json"), "{bad").unwrap();
    fs::write(root.join(crate::instances::FILE), "no database at all").unwrap();
    let market = crate::market::execute(vec![
        "show".into(),
        "--json".into(),
        "--root".into(),
        crate::store::market_dir(&root).into(),
    ]);
    let survival = survival::run(&root, &[], survival::Options::default());
    let archived = crate::ledger::archive::run(
        &root,
        &crate::ledger::archive::Options {
            older_than: 14,
            dry_run: true,
            today: NaiveDate::from_ymd_opt(2026, 12, 21).unwrap(),
            archived_at: "2026-12-21T00:00:00Z".into(),
        },
    );
    let bench = crate::store::bench(&root);
    fs::create_dir_all(bench.join("a")).unwrap();
    fs::write(bench.join("a").join("result.json"), "{bad").unwrap();
    let args = |op: &str, more: &[&Path]| {
        let mut v = vec![OsString::from(op)];
        v.extend(more.iter().map(|p| p.as_os_str().to_owned()));
        v.extend(["--root".into(), root.clone().into_os_string()]);
        v
    };
    let failures = crate::bench::execute(args("failures", &[]));
    let imported = |dir: &Path| crate::bench::execute(args("import", &[dir]));
    for (file, got) in [
        ("prices.json", market.unwrap_err().to_string()),
        (
            "agents.json",
            crate::agents::registry::Book::open(&root)
                .unwrap_err()
                .to_string(),
        ),
        (
            "instances.db",
            crate::instances::Store::open(&root)
                .err()
                .unwrap()
                .to_string(),
        ),
        ("records.db", report::report(&root).unwrap_err()),
        ("records.db", survival.unwrap_err()),
        ("records.db", cost::build(&root).err().unwrap()),
        (
            "records.db",
            crate::ledger::quota::report(&root, true).unwrap_err(),
        ),
        ("records.db", archived.unwrap_err()),
        (
            "records.db",
            crate::ledger::audit::pending(&crate::store::ledger_db(&root)).unwrap_err(),
        ),
        ("result.json", failures.unwrap_err().to_string()),
        ("result.json", imported(&bench).unwrap_err().to_string()),
        (
            "nowhere",
            imported(&root.join("nowhere")).unwrap_err().to_string(),
        ),
    ] {
        assert_eq!(got.matches(file).count(), 1, "{file}: {got}");
    }
    // The failed build leaves no half-written database behind.
    assert!(!crate::store::ledger_db_building(&root).exists());
}

#[test]
fn an_event_takes_what_a_landing_needs() {
    let args = json!({"type": "change.merged", "task": "T1", "run_id": "r1", "commit": "c1",
        "added": 1, "removed": 2, "test_lines": 3, "code_lines": 4, "cost_usd": 0.5,
        "title": "tide tables", "reviewer": "Marlin", "at": "2026-12-21T09:00:00+01:00"});
    let req = protocol::event_request(args.as_object().unwrap()).unwrap();
    let change = json!({"commit": "c1", "added": 1, "removed": 2, "test_lines": 3,
        "code_lines": 4});
    assert_eq!(req.detail.change, Some(change));
    assert_eq!((req.run.as_deref(), req.cost_usd), (Some("r1"), Some(0.5)));
    assert_eq!(req.title.as_deref(), Some("tide tables"));
    assert_eq!(req.detail.reviewer.as_deref(), Some("Marlin"));
    assert_eq!(req.detail.at.as_deref(), Some("2026-12-21T08:00:00Z"));
}

/// Each call also lacks its reason, so none could publish an event even if
/// the check under test were gone.
#[test]
fn an_event_refuses_a_wrong_number_by_name() {
    let root = temp("event-numbers");
    for (field, value, why) in [
        ("added", json!("3"), "event: added must be an integer"),
        ("removed", json!(-1), "event: removed must be an integer"),
        ("cost_usd", json!("1"), "event: cost_usd must be a number"),
        (
            "cost_usd",
            json!(-1),
            "event: the cost must be zero or more dollars",
        ),
        (
            "at",
            json!("noon"),
            "event: --at: expected RFC3339 time, got noon",
        ),
    ] {
        let mut args = json!({"type": "change.abandoned", "task": "T1"});
        args[field] = value;
        let call = req(1, "tools/call", json!({"name": "event", "arguments": args}));
        let r = transcript(&root, &[call]);
        assert_eq!(r[0]["error"]["message"], why);
    }
}

/// A run that is started here records where this program does.
#[test]
fn a_dispatched_run_gets_the_ledger_that_the_settings_name() {
    let home = crate::scratch::test_dir("mcp-settings");
    let _trial = crate::settings::tests::trial(&home, "[ledger]\nfolder = ~");
    let command = super::protocol::run_command(Path::new("task.json"), &home).unwrap();
    let named = (crate::settings::LEDGER.as_ref(), Some(home.as_os_str()));
    assert!(command.get_envs().any(|env| env == named));
}
