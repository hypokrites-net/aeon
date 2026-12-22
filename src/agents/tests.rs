// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use std::{
    fs,
    time::{SystemTime, UNIX_EPOCH},
};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = env::temp_dir().join(format!("aeon-agents-{id}"));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

// Plan fields from the Grok CLI capture in stablyai/orca issue 54210.
const GROK_PLAN: &str = r#"{
  "status": "ok", "plan": "Premium", "period": "weekly",
  "usedPercent": 26.11, "resetsAt": "2026-12-06T14:10:02Z",
  "payAsYouGo": {"mode":"unlimited","usedCents":0}, "partialFailure": null
}"#;

// planning's agy-usage.txt capture includes a second, unrelated model pool.
const AGY_PLAN: &str = "Gemini Models\tWeekly Limit Remaining\t90%\t2026-12-18T04:41:35Z\n\
    Gemini Models\tFive Hour Limit Remaining\t94%\t2026-12-11T20:19:04Z\n\
    Claude and GPT models\tWeekly Limit Remaining\t100%\t\n\
    Claude and GPT models\tFive Hour Limit Remaining\t100%\t\n";

const CLAUDE_PLAN: &str = r#"{"plan":{"renewal_date":"2027-01-06","rate_limits":{
  "five_hour":{"used_percentage":1,"resets_at":"2026-12-11T20:19:04Z"},
  "seven_day":{"used_percentage":100,"resets_at":"2026-12-18T04:41:35Z"},
  "seven_day_sonnet":{"used_percentage":13,"resets_at":1893456000}}}}"#;

fn record(root: &std::path::Path, agent: &str, window: &str, used: &str, reset: &str) {
    let words: Vec<String> = [
        "probe",
        "--agent",
        agent,
        "--window",
        window,
        "--used-pct",
        used,
        "--resets-at",
        reset,
        "--at",
        "2026-12-11T19:00:00Z",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    crate::store::record::run(root, &words).unwrap();
}

#[test]
fn agent_windows_come_from_recorded_probes_only() {
    let Temp(ref root) = Temp::new();
    // A usage file in the root is no source: only recorded readings count.
    fs::write(root.join("agy-usage.txt"), AGY_PLAN).unwrap();
    fs::write(root.join("usage.json"), CLAUDE_PLAN).unwrap();
    for name in ["Gemini-AG", "Claude"] {
        assert!(get(name).unwrap().quota(root).unwrap().is_empty());
    }
    for (name, used) in [("Gemini-AG", ["6", "10"]), ("Claude", ["1", "100"])] {
        record(root, name, "5h", used[0], "2026-12-11T20:19:04Z");
        record(root, name, "weekly", used[1], "2026-12-18T04:41:35Z");
        let agent = get(name).unwrap();
        let rows = agent.quota(root).unwrap();
        assert_eq!(rows.len(), 2);
        assert_ne!(rows[0].reading_id(), rows[1].reading_id());
        assert_eq!(
            rows[0].reading_id(),
            agent.quota(root).unwrap()[0].reading_id()
        );
        for (i, (window, reset)) in [
            ("5h", "2026-12-11T20:19:04.000000000Z"),
            ("weekly", "2026-12-18T04:41:35.000000000Z"),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(rows[i].window, window);
            assert_eq!(rows[i].used_pct, used[i].parse::<f64>().unwrap());
            assert_eq!(rows[i].resets_at.as_deref(), Some(reset));
            assert_eq!(rows[i].source, "record");
        }
    }
    assert!(get("Gemini-GPT").unwrap().quota(root).unwrap().is_empty());
    assert!(third_party_model(&["--model".into(), "claude-opus".into()]));
    assert!(third_party_model(&["--model=gpt-5".into()]));
    assert!(!third_party_model(&["--model=gemini-pro".into()]));
    let gpt = r#"{"stats":{"models":{"gpt-5":{"tokens":{"prompt":4,"candidates":3}}}}}"#;
    assert!(get("Gemini-AG").unwrap().parse_report(gpt).is_none());
    assert_eq!(
        get("Gemini-GPT")
            .unwrap()
            .parse_report(gpt)
            .unwrap()
            .tokens_in,
        Some(4)
    );
}

#[test]
fn refusals_require_provider_text_and_only_use_named_windows_and_resets() {
    for (name, message, window) in [
        ("Gemini-AG", "Gemini weekly quota exceeded", "weekly"),
        ("Claude", "You've hit your limit (5-hour)", "5h"),
        (
            "Codex",
            "You've hit your usage limit (secondary)",
            "secondary",
        ),
        (
            "Grok",
            "HTTP 402 Usage balance exhausted (weekly)",
            "weekly",
        ),
    ] {
        let agent = get(name).unwrap();
        let text = format!("{message}. Resets at 2026-12-18T05:41:35+01:00");
        let e = agent.quota_error(&text, 4, "run").unwrap();
        assert_eq!(e.agent, name);
        assert_eq!(e.run_id, "run");
        assert_eq!(e.window, Some(window));
        assert_eq!(
            e.resets_at.as_deref(),
            Some("2026-12-18T04:41:35.000000000Z")
        );
        assert!(!e.matched_text.is_empty() && message.contains(&e.matched_text));
        assert!(agent.quota_error(&text, 0, "run").is_none());
        for exit in [3, 4] {
            for failure in [
                "",
                "invalid configuration",
                "HTTP 429: too many requests",
                "quota probe failed",
            ] {
                assert!(agent.quota_error(failure, exit, "run").is_none());
            }
        }
    }
    let ag = get("Gemini-AG").unwrap();
    assert!(
        ag.quota_error(r#"{"type":"user","text":"quota exceeded"}"#, 4, "r")
            .is_none()
    );
    assert!(
        ag.quota_error("Claude weekly quota exceeded", 4, "r")
            .is_none()
    );
    let e = ag
        .quota_error("Quota exhausted. Monthly plan renews 2027-01-06", 3, "r")
        .unwrap();
    assert_eq!((e.window, e.resets_at), (None, None));
    let e = get("Codex")
        .unwrap()
        .quota_error(
            r#"{"error":{"type":"usage_limit_reached","resets_at":1800000000}}"#,
            1,
            "r",
        )
        .unwrap();
    assert_eq!(
        e.resets_at.as_deref(),
        Some("2027-01-15T08:00:00.000000000Z")
    );
    assert_eq!(e.window, None);
}

#[test]
fn existing_dispatches_and_harness_probes_keep_their_original_observation() {
    use crate::ledger::db;
    use rusqlite::Connection;
    let Temp(ref root) = Temp::new();
    fs::create_dir(crate::store::ledger_dir(root)).unwrap();
    fs::write(crate::store::ledger_dir(root).join("day.jsonl"), r#"{"event":"probe","agent":"Claude","window":"weekly","used_pct":38,"resets_at":"2026-12-21T00:00:00Z","ts":"2026-12-20T04:00:00Z","source":"harness"}
{"event":"probe","agent":"Claude","window":"5h","used_pct":100,"ts":"2026-12-20T05:00:00Z","resets_at":"2026-12-20T06:00:00Z","source":"user"}"#).unwrap();
    let rows = get("Claude").unwrap().quota(root).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].used_pct, 38.);
    let path = crate::store::ledger_db(root);
    let old = Connection::open(&path).unwrap();
    old.execute_batch("CREATE TABLE quota_dispatch(agent TEXT,window TEXT,observed_at TEXT,run_id TEXT,phase TEXT,source TEXT,missing_reason TEXT);
        INSERT INTO quota_dispatch VALUES ('Claude','weekly','2026-12-20T04:00:00.000000000Z','r','start','harness',NULL);").unwrap();
    old.execute_batch(db::SCHEMA).unwrap();
    drop(old);
    with_usage("Claude", "new", root, root, |_| panic!(), |_| ());
    let conn = Connection::open(&path).unwrap();
    let ids: Vec<String> = conn
        .prepare("SELECT reading_id FROM quota_dispatch WHERE window='weekly' AND phase='start'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(ids, [rows[0].reading_id(), rows[0].reading_id()]);
}

#[test]
fn run_ids_resolve_to_readings_missing_reasons_and_refusals_after_rebuild() {
    use rusqlite::Connection;
    use serde_json::json;
    let Temp(ref root) = Temp::new();
    record(root, "Claude", "5h", "1", "2026-12-11T20:19:04Z");
    record(root, "Claude", "weekly", "100", "2026-12-18T04:41:35Z");
    let mut start = json!({"event":"start"});
    let mut end = json!({"event":"end","exit":4});
    with_usage(
        "Claude",
        "run",
        root,
        root,
        |_| panic!("no CLI probe"),
        |record| {
            record(&mut start);
            fs::write(root.join("stdout.log"), r#"{"type":"rate_limit_event","rate_limit_info":{"rateLimitType":"five_hour","utilization":0.23,"resetsAt":1800000000}}
{"type":"rate_limit_event","rateLimitInfo":{"rateLimitType":"seven_day","utilization":"bad","resetsAt":1800003600}}"#).unwrap();
            fs::write(
                root.join("stderr.log"),
                "You've hit your weekly limit. Resets at 2026-12-18T04:41:35Z",
            )
            .unwrap();
            record(&mut end);
        },
    );
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(crate::ledger::db::SCHEMA).unwrap();
    crate::ledger::db::carry(&conn, &crate::store::ledger_db(root)).unwrap();
    for (row, window, expected) in [
        (&start, "5h", Some(1.)),
        (&start, "weekly", Some(100.)),
        (&end, "5h", Some(23.)),
        (&end, "weekly", None),
    ] {
        let id = row["reading_ids"][window].as_str().unwrap();
        let (used, reason): (Option<f64>, Option<String>) = conn
            .query_row(
                "SELECT r.used_pct, r.missing_reason FROM quota_reading r
             JOIN quota_dispatch d USING(reading_id,agent,window)
             WHERE d.run_id='run' AND d.phase=? AND r.window=? AND r.reading_id=?",
                [row["event"].as_str().unwrap(), window, id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(used, expected);
        assert_eq!(reason.is_some_and(|s| !s.is_empty()), expected.is_none());
    }
    let id = end["quota_error_id"].as_str().unwrap();
    let reset: String = conn
        .query_row(
            "SELECT resets_at FROM quota_error WHERE error_id=? AND run_id='run'
        AND agent='Claude' AND window='weekly' AND matched_text<>''",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(reset, "2026-12-18T04:41:35.000000000Z");
}

#[test]
fn grok_plan_is_used_while_agy_reports_remaining() {
    let (used, reset) = grok_usage(GROK_PLAN, "weekly").unwrap();
    assert_eq!(used, 26.11);
    assert_eq!(100. - used, 73.89);
    assert_eq!(reset, "2026-12-06T14:10:02.000000000Z");
    assert_eq!(
        agy_usage(AGY_PLAN, "weekly").unwrap(),
        (10., "2026-12-18T04:41:35.000000000Z".into())
    );
    assert_eq!(
        agy_usage(AGY_PLAN, "5h").unwrap(),
        (6., "2026-12-11T20:19:04.000000000Z".into())
    );
    let full = AGY_PLAN
        .replace("90%", "100%")
        .replace("04:41:35Z", "05:41:35+01:00");
    assert_eq!(
        agy_usage(&full, "weekly").unwrap(),
        (0., "2026-12-18T04:41:35.000000000Z".into())
    );
}

#[test]
fn invalid_plan_fields_do_not_imply_a_full_allowance() {
    for invalid in [
        "not json".into(),
        GROK_PLAN.replace("26.11", "101"),
        GROK_PLAN.replace("weekly", "daily"),
        GROK_PLAN.replace("2026-12-06", "invalid"),
        GROK_PLAN.replace("ok", "error"),
        GROK_PLAN.replace("26.11", "null"),
    ] {
        assert!(!grok_usage(&invalid, "weekly").unwrap_err().is_empty());
    }
    for invalid in [
        "garbage".into(),
        AGY_PLAN.replace("90%", "-1%"),
        AGY_PLAN.replace("90%", "NaN%"),
        AGY_PLAN.replace("90%", "101%"),
        AGY_PLAN.replace("Gemini Models", "Other Models"),
        AGY_PLAN.replace("2026-12-18", "invalid"),
        AGY_PLAN.repeat(2),
    ] {
        assert!(!agy_usage(&invalid, "weekly").unwrap_err().is_empty());
    }
}

#[test]
fn usage_output_is_bounded_and_must_be_utf8() {
    assert!(read_usage([0xff].as_slice()).is_err());
    assert_eq!(read_usage(AGY_PLAN.as_bytes()).unwrap(), AGY_PLAN);
    assert_eq!(read_usage(io::repeat(b'x')), Err("oversized usage output"));
}

#[test]
fn dispatch_samples_both_boundaries_and_preserves_missing_reasons() {
    use crate::ledger::{db, quota};
    use rusqlite::Connection;
    let Temp(ref root) = Temp::new();
    let mut grok = [Ok(GROK_PLAN.into()), Err("usage command timed out")].into_iter();
    let outcome = with_usage(
        "Grok",
        "g",
        root,
        root,
        |args| {
            assert_eq!(args, ["grok", "usage", "--json"]);
            grok.next().unwrap()
        },
        |_| {
            let q = quota::read(root);
            assert_eq!(q.len(), 1);
            assert_eq!(
                (&*q[0].agent, &*q[0].window, q[0].used_pct),
                ("Grok", "weekly", 26.11)
            );
            Err::<(), _>("launch failed")
        },
    );
    assert_eq!(outcome, Err("launch failed"));
    assert!(grok.next().is_none());
    let mut agy = [
        AGY_PLAN.to_owned(),
        AGY_PLAN.replace("90%", "n/a").replace("94%", "72%"),
    ]
    .into_iter();
    with_usage(
        "Gemini-AG",
        "a",
        root,
        root,
        |args| {
            assert_eq!(args, ["agy", "usage"]);
            Ok(agy.next().unwrap())
        },
        |_| assert_eq!(quota::read(root).len(), 3),
    );
    with_usage(
        "Gemini-GPT",
        "other",
        root,
        root,
        |_| panic!("unrelated pool"),
        |_| (),
    );
    let db = crate::store::ledger_db(root);
    let fresh = Connection::open_in_memory().unwrap();
    fresh.execute_batch(db::SCHEMA).unwrap();
    db::carry(&fresh, &db).unwrap();
    let rows: Vec<Value> = fresh
        .prepare(
            "SELECT json_array(run_id, phase, window, used_pct, missing_reason)
             FROM quota_dispatch LEFT JOIN quota USING(agent, window, observed_at)
             ORDER BY run_id, phase DESC, window",
        )
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|row| serde_json::from_str(&row.unwrap()).unwrap())
        .collect();
    assert_eq!(
        Value::Array(rows),
        serde_json::json!([
            ["a", "start", "5h", 6.0, null],
            ["a", "start", "weekly", 10.0, null],
            ["a", "end", "5h", 28.0, null],
            ["a", "end", "weekly", null, "invalid remaining percentage"],
            ["g", "start", "weekly", 26.11, null],
            ["g", "end", "weekly", null, "usage command timed out"]
        ])
    );
}

#[test]
fn registry_loads_generated_documents_and_per_model_router_entries() {
    let Temp(ref dir) = Temp::new();
    fs::write(
        dir.join("agents.json"),
        r#"{
        "Codex":{"models":["new","older"],"default":"new","default_effort":"high"},
        "OpenRouter":{"default_effort":"medium","host":"openrouter"},
        "One-OR":{"default":"provider/one"},
        "Two":{"host":"openrouter","models":["provider/two"],"default_effort":"low"}
    }"#,
    )
    .unwrap();
    fs::write(dir.join("capabilities.json"), r#"{
        "_about":"fixture",
        "Codex":{"capabilities":["test"],"limits":{"context_window":{"value":512},"max_output_tokens":{"value":"unknown"}}},
        "OpenRouter":{"capabilities":["shared"]}
    }"#).unwrap();
    let registry = Registry::load(dir).unwrap();
    let codex = registry.get("codex").unwrap();
    assert_eq!(codex.models(), ["new", "older"]);
    assert_eq!(codex.default_effort(), Some("high"));
    assert!(codex.requires_ok("test"));
    assert!(codex.requires_ok("context:512"));
    for need in ["missing", "context:513", "context:bad", "output:1"] {
        assert!(!codex.requires_ok(need));
    }
    assert!(registry.get("_generated").is_none());
    assert!(registry.get("absent").is_none());
    let log = "> Tokens: 40 sent, 12 received. Cost: $0.1 message, $0.3 session.";
    for (name, model, effort) in [
        ("One-OR", "provider/one", "medium"),
        ("Two", "provider/two", "low"),
    ] {
        let agent = registry.all().find(|a| a.name() == name).unwrap();
        assert_eq!(agent.platform().billing(), Billing::Metered);
        assert_eq!(agent.default_effort(), Some(effort));
        assert!(agent.requires_ok("shared"));
        let report = agent.parse_report(log).unwrap();
        assert_eq!(report.model.as_deref(), Some(model));
        assert_eq!(report.cost_usd, Some(0.1));
        assert_eq!(report.tokens_in, Some(40));
        assert_eq!(report.exit, None);
    }
    fs::write(dir.join("agents.json"), "{").unwrap();
    assert!(Registry::load(dir).is_err());
}

#[test]
fn registry_preserves_session_json_for_every_reader() {
    let Temp(ref dir) = Temp::new();
    for (path, data) in [
        (
            "sessions/rollout-a.jsonl",
            include_str!("../../tests/fixtures/codex-v1/sessions/rollout-b.jsonl"),
        ),
        (
            "projects/a/session.jsonl",
            include_str!("../../tests/fixtures/claude-v1/projects/example/one.jsonl"),
        ),
        (
            "sessions/a/one/usage.json",
            include_str!("../../tests/fixtures/grok-v1/sessions/example/one/usage.json"),
        ),
        (
            "tmp/a/chats/one.jsonl",
            include_str!("../../tests/fixtures/gemini-cli-v1/tmp/proj-b/chats/session-2.jsonl"),
        ),
        (
            "records/day.jsonl",
            r#"{"ts":"2026-01-01T00:00:00Z","event":"start","agent":"Gemini-GPT","run_id":"abc"}"#,
        ),
        (
            ".aider.chat.history.md",
            "> Model: openrouter/deepseek/example\n> Tokens: 10 sent, 3 received.",
        ),
    ] {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
    let readers: [(&str, &dyn SessionAdapter); 8] = [
        ("Codex", &sessions::Codex),
        ("Claude", &sessions::Claude),
        ("Grok", &sessions::Grok),
        ("Gemini-AG", &sessions::GeminiAg),
        ("Gemini-GPT", &sessions::GeminiAg),
        ("Gemini-CLI", &sessions::GeminiCli),
        ("DeepSeek", &sessions::DeepSeek),
        ("OpenRouter", &sessions::Aider),
    ];
    for (name, reader) in readers {
        let expected = reader.scan(dir, None).unwrap();
        assert!(!expected.sessions.is_empty(), "{name}");
        let actual = get(name)
            .unwrap()
            .session_adapter()
            .scan(dir, None)
            .unwrap();
        assert_eq!(actual.to_json(), expected.to_json(), "{name}");
    }
}

#[test]
fn bindings_preserve_live_aliases_and_cli_spelling() {
    for (process, name) in [
        (Process::ClaudeCode, "Claude"),
        (Process::Codex, "Codex"),
        (Process::Grok, "Grok"),
        (Process::GeminiAg, "Gemini-AG"),
        (Process::GeminiCli, "Gemini-CLI"),
        (Process::Other, "Other"),
    ] {
        assert!(matches_process(process, &name.to_lowercase()));
        assert!(matches_process(process, &format!("{process:?}")));
        assert!(!matches_process(process, "Gemini-GPT"));
    }
    assert!(session_client("Codex").is_none());
    assert!(session_client("gemini-gpt").is_none());
    assert_eq!(get("Gemini-AG (Claude/GPT)").unwrap().name(), "Gemini-GPT");
    assert_eq!(get("aider").unwrap().name(), "OpenRouter");
    assert!(all().any(|a| a.name() == "DeepSeek-OR"));
}

#[test]
fn codex_uses_latest_cumulative_usage_and_local_quota() {
    let agent = get("Codex").unwrap();
    assert_eq!(agent.platform().icon(), "openai");
    let report = agent.parse_report(r#"{"type":"turn.completed","usage":{"input_tokens":10,"output_tokens":2}}
{"payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":45,"cached_input_tokens":30,"output_tokens":4}}}}
{"type":"turn.failed"}"#).unwrap();
    assert_eq!(report.tokens_in, Some(45));
    assert_eq!(report.tokens_cached, Some(30));
    assert_eq!(report.tokens_out, Some(4));
    assert_eq!(report.exit.as_deref(), Some("failed"));
    let rollout = agent
        .parse_report(include_str!(
            "../../tests/fixtures/codex-v1/sessions/rollout-b.jsonl"
        ))
        .unwrap();
    assert_eq!(
        (rollout.tokens_in, rollout.tokens_cached, rollout.tokens_out),
        (Some(12), Some(3), Some(2))
    );
    assert_eq!(rollout.exit, None);
    let Temp(ref dir) = Temp::new();
    fs::create_dir(dir.join("sessions")).unwrap();
    fs::write(
        dir.join("sessions/rollout-test.jsonl"),
        r#"{"timestamp":"2026-12-18T01:00:00Z","rate_limits":{"primary":{"used_percent":19}}}"#,
    )
    .unwrap();
    assert_eq!(agent.quota(dir).unwrap()[0].used_pct, 19.);
}

#[test]
fn claude_replaces_repeated_message_usage() {
    let agent = get("Claude").unwrap();
    assert_eq!(agent.platform().name(), "Anthropic");
    let r = agent
        .parse_report(include_str!(
            "../../tests/fixtures/claude-v1/projects/example/one.jsonl"
        ))
        .unwrap();
    assert_eq!(
        (r.tokens_in, r.tokens_cached, r.tokens_out),
        (Some(124), Some(110), Some(13))
    );
}

#[test]
fn grok_reads_usage_or_last_complete_smf() {
    let agent = get("Grok").unwrap();
    assert_eq!(agent.platform().billing(), Billing::Quota);
    assert_eq!(agent.platform().name(), "xAI");
    let r = agent
        .parse_report(include_str!(
            "../../tests/fixtures/grok-v1/sessions/example/one/usage.json"
        ))
        .unwrap();
    assert_eq!(
        (r.tokens_in, r.tokens_cached, r.tokens_out),
        (Some(100), Some(60), Some(24))
    );
    let text = "SMF/1\nstatus: done ok\nEND\nSMF/1\nagent: Grok\nstatus: blocked index\nuse: in=? out=2 usd=0.25 s=?\nEND\nSMF/1\nstatus: done ok";
    let r = agent.parse_report(&text.replace('\n', "\r\n")).unwrap();
    assert_eq!(r.exit.as_deref(), Some("blocked index"));
    assert_eq!(
        (r.tokens_in, r.tokens_out, r.cost_usd),
        (None, Some(2), Some(0.25))
    );
    assert!(get("Claude").unwrap().parse_report(text).is_none());
}

#[test]
fn antigravity_pools_share_stats_but_have_distinct_footers() {
    let ag = get("Gemini-AG").unwrap();
    let gpt = get("Gemini-GPT").unwrap();
    for agent in [ag, gpt] {
        assert_eq!(agent.platform().name(), "Google");
        let r = agent.parse_report(r#"{"stats":{"models":{"first":{"tokens":{"prompt":3,"candidates":2}},"second":{"tokens":{"prompt":5,"candidates":1}}}}}"#).unwrap();
        assert_eq!((r.tokens_in, r.tokens_out), (Some(8), Some(3)));
    }
    let text = "---agent-footer---\nagent: Gemini-GPT\nexit: ok\ntokens_in: 42\ntokens_out: unknown\n---end-footer---";
    assert!(ag.parse_report(text).is_none());
    let r = gpt.parse_report(text).unwrap();
    assert_eq!(r.exit.as_deref(), Some("ok"));
    assert_eq!((r.tokens_in, r.tokens_out), (Some(42), None));
}

#[test]
fn deepseek_reads_rounded_aider_log_without_assuming_cache() {
    let agent = get("deepseek").unwrap();
    assert_eq!(agent.platform().name(), "OpenRouter");
    assert!(agent.platform().price_source().contains("generation"));
    let r = agent
        .parse_report(
            "Tokens: 1.2k sent, 200 cache hit, 15 received.\nTokens: 300 sent, 2 received.",
        )
        .unwrap();
    assert_eq!(
        (r.tokens_in, r.tokens_cached, r.tokens_out),
        (Some(1500), None, Some(17))
    );
    assert!(
        agent
            .parse_report("Tokens: 1 sent, 8 cache hit, 2 received.")
            .is_none()
    );
    assert!(agent.parse_report("SMF/1\nstatus: done ok").is_none());
}

// Grok 1.0.112's answer to `grok usage --json` without its background service.
const GROK_REFUSAL: &str =
    "`grok usage` can't show your plan's usage here yet. Run /usage inside grok instead.\n";

#[test]
fn refused_grok_probe_marks_the_last_good_reading_until_a_fresh_one() {
    use crate::ledger::quota;
    let Temp(ref root) = Temp::new();
    let run = |answer: &str| {
        let answer = answer.to_owned();
        with_usage("Grok", "g", root, root, |_| Ok(answer.clone()), |_| ());
    };
    let reset = DateTime::<Utc>::from(SystemTime::now()) + chrono::Duration::days(3);
    let reset = reset.to_rfc3339_opts(SecondsFormat::Secs, true);
    let plan = GROK_PLAN.replace("2026-12-06T14:10:02Z", &reset);
    run(&plan);
    let q = quota::read(root);
    assert_eq!((q.len(), q[0].unavailable_since.as_deref()), (1, None));
    let good = q[0].observed_at.clone();

    run(GROK_REFUSAL);
    let q = quota::read(root);
    assert_eq!(q.len(), 1);
    assert_eq!((q[0].used_pct, &q[0].observed_at), (26.11, &good));
    assert!(q[0].unavailable_since.is_none());
    let failed = q[0].probe_failed_at.clone().expect("marked after refusal");
    assert!(failed > good);
    let text = quota::report(root, false).unwrap();
    let line = text.lines().find(|l| l.starts_with("Grok ")).unwrap();
    assert!(line.starts_with("Grok weekly 26.11% used"), "{line}");
    let end = format!("observed {good} (grok usage --json); probe failed {failed}");
    assert!(line.ends_with(&end), "{line}");
    let json = grok_json(root);
    assert_eq!(json["probe_failed_at"], failed.as_str());
    assert!(json.get("unavailable_since").is_none());

    let fresh = plan.replace("26.11", "40.5");
    run(&fresh);
    // The report above also stored local Codex rows.
    let q: Vec<_> = quota::read(root)
        .into_iter()
        .filter(|q| q.agent == "Grok")
        .collect();
    assert_eq!(
        (q[0].used_pct, q[0].probe_failed_at.as_deref()),
        (40.5, None)
    );
    assert!(q[0].observed_at > failed);
    let json = grok_json(root);
    assert!(json.get("probe_failed_at").is_none());
}

// The report also lists this machine's own Codex rollouts: pick Grok's row.
fn grok_json(root: &Path) -> Value {
    let all: Value =
        serde_json::from_str(&crate::ledger::quota::report(root, true).unwrap()).unwrap();
    let row = all
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["agent"] == "Grok");
    row.unwrap().clone()
}
