// SPDX-License-Identifier: BSD-3-Clause
//! Recorded runs against golden JSON (tests/fixtures/protocol), the event
//! log and liminal-net's test transport. Nothing starts a process.
//! `AEON_BLESS=1` rewrites the golden files.
use super::a2a::{Task, TaskState};
use super::bus::testing::Scratch;
use super::bus::{EventLog, Memory, Net, Sink, Subscriber, read_log};
use super::cdevents::{self, Detail};
use super::cloudevent::Route;
use super::dispatch::{self, EventRequest};
use super::emit::{self, Emitter, Finish, Usage};
use super::recognise;
use crate::canonical;
use crate::run::RunOutcome;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/protocol")
}

fn golden(name: &str, value: &Value) {
    let path = golden_dir().join(format!("{name}.json"));
    let text = canonical::to_string_pretty(value).unwrap() + "\n";
    if std::env::var_os("AEON_BLESS").is_some() {
        std::fs::create_dir_all(golden_dir()).unwrap();
        std::fs::write(&path, &text).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .replace("\r\n", "\n");
    assert_eq!(text, want, "golden {name}");
}

fn clock() -> emit::Clock {
    let mut n = 0;
    Box::new(move || {
        n += 1;
        format!("2026-12-21T10:00:{n:02}.000Z")
    })
}

fn task() -> Task {
    Task::parse(
        r#"{"id":"T1347q::AI M&C.Aeon","contextId":"O14","metadata":{
            "liminal.role":"code","liminal.effort":"medium","liminal.repo":"liminal/incoming/aeon",
            "liminal.files":["src/run.rs"],"liminal.needs":["wsl"],"liminal.brief":"briefs/T1347.md",
            "liminal.agent":"Codex","liminal.model":"gpt-6.3-astra","liminal.run":"r1"}}"#,
    )
    .unwrap()
}

fn route() -> Route {
    Route {
        task: "T1347q".into(),
        project: Some("AI M&C.Aeon".into()),
        agent: Some("Codex".into()),
        model: Some("gpt-6.3-astra".into()),
        effort: Some("medium".into()),
        run: Some("r1".into()),
    }
}

fn outcome(code: i32) -> RunOutcome {
    RunOutcome {
        spawn_failed: false,
        first_output_ms: Some(10),
        stalled: false,
        acceptance: None,
        exit_code: code,
        timed_out: false,
        stopped: false,
        tui: false,
        browser: false,
    }
}

fn usage() -> Usage {
    Usage {
        model: Some("gpt-6.3-astra".into()),
        input: Some(251_004),
        output: Some(52_873),
        cache_read: Some(120_000),
        reasoning: Some(9_000),
        cost_usd: Some(0.42),
        cost_kind: Some("exact".into()),
        remarks: None,
        exit: None,
    }
}

const STDOUT: &str = "working...\nSMF/1\ntask: T1347q\nrepo: liminal/incoming/aeon\nfiles: src/run.rs\ndone-when: tests pass\n\ntrailing\n";

fn finished() -> Finish {
    Finish {
        usage: usage(),
        remarks: Some("Split the parser; one test was flaky.".into()),
        result: emit::smf_block(STDOUT),
        change: Some(emit::change_value(
            "codex/T1347q",
            "3e9b51c",
            "abc1234",
            2,
            "10\t2\tsrc/run.rs\n5\t0\ttests/run.rs\n-\t-\tlogo.png\n",
            Some("liminal/incoming/aeon"),
        )),
        logs: vec![
            ("C:/w/logs/r1/stdout.log".into(), "text/plain"),
            ("/w/logs/r1/actions.jsonl".into(), "application/jsonl"),
        ],
        input_required: false,
        exit: None,
    }
}

/// A recorded completed run, every event in order.
fn completed_run(sinks: Vec<Box<dyn Sink>>, rerun: bool) -> Vec<Value> {
    let memory = Memory::default();
    let mut all: Vec<Box<dyn Sink>> = vec![Box::new(memory.clone())];
    all.extend(sinks);
    let mut e = Emitter::new(task(), route(), clock(), all);
    emit::start(&mut e, &[("C:/w/logs/r1/stdout.log".into(), "text/plain")]);
    let state = emit::final_state(&outcome(0));
    emit::finish(&mut e, state, &finished(), rerun);
    assert!(e.errors.is_empty(), "{:?}", e.errors);
    memory.events()
}

fn find<'a>(events: &'a [Value], kind: &str, pick: impl Fn(&Value) -> bool) -> &'a Value {
    events
        .iter()
        .find(|e| e["type"] == kind && pick(e))
        .unwrap_or_else(|| panic!("no {kind}"))
}

fn state_of(e: &Value) -> &str {
    e["data"]["status"]["state"].as_str().unwrap_or("")
}

#[test]
fn completed_run_matches_golden_events() {
    let events = completed_run(Vec::new(), false);
    let kinds: Vec<String> = events
        .iter()
        .map(|e| match e["type"].as_str().unwrap() {
            super::a2a::STATUS_TYPE => state_of(e).to_owned(),
            super::a2a::ARTIFACT_TYPE => e["data"]["artifact"]["name"].as_str().unwrap().to_owned(),
            other => other.to_owned(),
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "TASK_STATE_SUBMITTED",
            "TASK_STATE_WORKING",
            "logs",
            "logs",
            "remarks",
            "result",
            "change",
            "TASK_STATE_COMPLETED",
            cdevents::CHANGE_CREATED,
        ]
    );
    let a = super::a2a::STATUS_TYPE;
    golden(
        "status-submitted",
        find(&events, a, |e| state_of(e) == "TASK_STATE_SUBMITTED"),
    );
    golden(
        "status-working",
        find(&events, a, |e| state_of(e) == "TASK_STATE_WORKING"),
    );
    golden(
        "status-completed",
        find(&events, a, |e| state_of(e) == "TASK_STATE_COMPLETED"),
    );
    let art = |name: &'static str, last: bool| {
        move |e: &Value| e["data"]["artifact"]["name"] == name && e["data"]["lastChunk"] == last
    };
    let b = super::a2a::ARTIFACT_TYPE;
    golden("artifact-logs-first", find(&events, b, art("logs", false)));
    golden("artifact-logs-last", find(&events, b, art("logs", true)));
    golden("artifact-remarks", find(&events, b, art("remarks", true)));
    golden("artifact-result", find(&events, b, art("result", true)));
    golden("artifact-change", find(&events, b, art("change", true)));
    golden(
        "change-created",
        find(&events, cdevents::CHANGE_CREATED, |_| true),
    );
    // Every event is a CloudEvent with the routing extensions.
    for e in &events {
        assert!(super::cloudevent::valid(e));
        assert_eq!(e["lmtask"], "T1347q");
        assert_eq!(e["lmrun"], "r1");
        assert_eq!(e["lmagent"], "Codex");
        assert_eq!(e["lmproject"], "AI M&C.Aeon");
    }
}

#[test]
fn rerun_publishes_change_updated() {
    let first = completed_run(Vec::new(), false);
    assert!(emit::is_rerun(&first, "T1347q"));
    assert!(!emit::is_rerun(&first, "T1348"));
    let events = completed_run(Vec::new(), true);
    let last = events.last().unwrap();
    assert_eq!(last["type"], cdevents::CHANGE_UPDATED);
    golden("change-updated", last);
}

#[test]
fn failed_canceled_and_input_required_runs() {
    let run = |out: RunOutcome, input_required: bool| {
        let memory = Memory::default();
        let mut e = Emitter::new(task(), route(), clock(), vec![Box::new(memory.clone())]);
        emit::start(&mut e, &[]);
        let done = Finish {
            input_required,
            change: finished().change,
            ..Finish::default()
        };
        emit::finish(&mut e, emit::final_state(&out), &done, false);
        memory.events()
    };
    let failed = run(outcome(2), false);
    assert_eq!(state_of(failed.last().unwrap()), "TASK_STATE_FAILED");
    // A failed run announces no change, even with commits.
    assert!(failed.iter().all(|e| e["type"] != cdevents::CHANGE_CREATED));
    golden("status-failed", failed.last().unwrap());
    let coded = dispatch::finish_from_logs(Path::new("no-such-dir"), &task(), &outcome(2));
    assert_eq!(coded.exit, Some(2));
    let memory = Memory::default();
    let mut e = Emitter::new(task(), route(), clock(), vec![Box::new(memory.clone())]);
    emit::finish(&mut e, TaskState::Failed, &coded, false);
    let last = memory.events().pop().unwrap();
    assert_eq!(last["data"]["metadata"]["liminal.exit"], 2);
    let mut never = outcome(127);
    never.spawn_failed = true;
    for none in [outcome(0), never] {
        let done = dispatch::finish_from_logs(Path::new("no-such-dir"), &task(), &none);
        assert_eq!(done.exit, None);
    }
    let mut stopped = outcome(0);
    stopped.stopped = true;
    let canceled = run(stopped, false);
    golden("status-canceled", canceled.last().unwrap());
    let mut tui = outcome(1);
    tui.tui = true;
    let waited = run(tui, true);
    let input = find(&waited, super::a2a::STATUS_TYPE, |e| {
        state_of(e) == "TASK_STATE_INPUT_REQUIRED"
    });
    golden("status-input-required", input);
    let mut timed = outcome(0);
    timed.timed_out = true;
    assert_eq!(emit::final_state(&timed), TaskState::Failed);
}

#[test]
fn status_is_published_only_on_change() {
    let memory = Memory::default();
    let mut e = Emitter::new(task(), route(), clock(), vec![Box::new(memory.clone())]);
    assert!(e.status(TaskState::Working, &Usage::default()).is_some());
    assert!(e.status(TaskState::Working, &usage()).is_none());
    assert_eq!(memory.events().len(), 1);
}

/// Study test 19: a paused run stays working with `liminal.paused`; the
/// recogniser and `aeon top` read it; a stop by signal (TERM, A2A cancel)
/// ends canceled.
#[test]
fn a_paused_run_is_working_with_liminal_paused() {
    let memory = Memory::default();
    let mut e = Emitter::new(task(), route(), clock(), vec![Box::new(memory.clone())]);
    e.status(TaskState::Working, &Usage::default());
    let paused = e.paused(true, &Usage::default());
    assert_eq!(paused["data"]["status"]["state"], "TASK_STATE_WORKING");
    assert_eq!(paused["data"]["metadata"]["liminal.paused"], true);
    let rows = recognise::rows(&memory.events());
    assert!(rows.values().next().unwrap().paused);
    e.paused(false, &Usage::default());
    let rows = recognise::rows(&memory.events());
    assert!(!rows.values().next().unwrap().paused);
    assert_eq!(memory.events().len(), 3);

    let mut stopped = outcome(143);
    stopped.stopped = true;
    let cancel = crate::run::control::a2a_cancel();
    assert_eq!(
        crate::run::control::control(cancel),
        crate::run::control::Control::Stop
    );
    assert_eq!(emit::final_state(&stopped), TaskState::Canceled);
}

#[test]
fn stage_events_match_golden() {
    let cases: [(&str, &str, Detail); 5] = [
        ("change-reviewed", "change.reviewed", Detail::default()),
        (
            "change-merged",
            "change.merged",
            Detail {
                subject: Some("codex/T1347q".into()),
                repo: Some("liminal/incoming/aeon".into()),
                ..Detail::default()
            },
        ),
        (
            "change-abandoned",
            "change.abandoned",
            Detail {
                reason: Some("rejected".into()),
                ..Detail::default()
            },
        ),
        (
            "testcaserun-started",
            "testcaserun.started",
            Detail::default(),
        ),
        (
            "testcaserun-finished",
            "testcaserun.finished",
            Detail {
                outcome: Some("failure".into()),
                reason: Some("undo check passed with the fix removed".into()),
                ..Detail::default()
            },
        ),
    ];
    for (file, name, detail) in cases {
        let memory = Memory::default();
        let req = EventRequest {
            kind: name.into(),
            task: "T1347q::Zeta".into(),
            agent: Some("Claude".into()),
            run: Some("rev1".into()),
            detail,
            ..EventRequest::default()
        };
        let mut event = dispatch::event(&req, vec![Box::new(memory.clone())], clock()).unwrap();
        assert_eq!(memory.events(), vec![event.clone()]);
        // Ids carry a nonce: check their form, then fix them for the golden file.
        let id = event["id"].as_str().unwrap().to_owned();
        assert!(id.starts_with("T1347q-") && id.ends_with("-0001"), "{id}");
        assert_eq!(event["data"]["context"]["id"], id.as_str());
        event["id"] = "ID".into();
        event["data"]["context"]["id"] = "ID".into();
        golden(file, &event);
    }
    // Without a run, two events of one task never share an id.
    let req = EventRequest {
        kind: "change.merged".into(),
        task: "T5".into(),
        ..EventRequest::default()
    };
    let a = dispatch::event(&req, vec![], clock()).unwrap();
    let b = dispatch::event(&req, vec![], clock()).unwrap();
    assert_ne!(a["id"], b["id"]);
    assert!(a.get("lmrun").is_none());
    let bad = EventRequest {
        kind: "change.abandoned".into(),
        task: "T5".into(),
        ..EventRequest::default()
    };
    assert!(dispatch::event(&bad, vec![], clock()).is_err());
}

#[test]
fn card_and_protocols_match_golden() {
    let mut card = super::card();
    card["version"] = "VERSION".into();
    golden("card", &card);
    golden("protocols", &super::protocols());
    let ext = &super::card()["capabilities"]["extensions"][0];
    assert_eq!(ext["uri"], super::EXTENSION_URI);
}

#[test]
fn recorded_run_over_liminal_net_and_into_the_log() {
    let scratch = Scratch::new();
    let sub = Subscriber::serve(scratch.config("x"), None).unwrap();
    let net = Net::with(scratch.config("aeon-pub-run")).unwrap();
    let log = scratch.0.join("state/events.jsonl");
    let events = completed_run(vec![Box::new(net), Box::new(EventLog(log.clone()))], false);
    assert_eq!(sub.received(), events);
    let stored = read_log(&log).unwrap();
    assert_eq!(stored.len(), events.len());
    for (a, b) in stored.iter().zip(&events) {
        assert_eq!(canonical::text(a), canonical::text(b));
    }
    // The log is canonical JSON, one event per line.
    let text = std::fs::read_to_string(&log).unwrap();
    for (line, e) in text.lines().zip(&events) {
        assert_eq!(line, canonical::to_string(e).unwrap());
    }
}

#[test]
fn monitor_shows_only_what_it_recognises() {
    let mut events = completed_run(Vec::new(), false);
    let unknown = json!({"specversion":"1.0","id":"u1","source":"/x","type":"org.example.future.0.1.0","lmtask":"T1347q","data":{"stage":"warp"}});
    events.push(unknown.clone());
    let other = json!({"specversion":"1.0","id":"u2","source":"/x","type":"org.example.only","lmtask":"T9","data":{}});
    events.push(other);
    let rows = recognise::rows(&events);
    // An unknown type alone shows no row at all.
    assert!(!rows.contains_key("T9"));
    let row = &rows["T1347q"];
    assert_eq!(row.stage.as_deref(), Some("finished-unreviewed"));
    assert_eq!(
        row.cells(),
        "T1347q  finished-unreviewed  tokens 251004:52873  cost $0.42"
    );
    assert_eq!(row.artifacts, ["logs", "remarks", "result", "change"]);
    // Landed after review; then an unrecognised stage blanks the cell.
    let review = |kind: &str, reason: Option<&str>| {
        let mut custom = serde_json::Map::new();
        if let Some(r) = reason {
            custom.insert("liminal.reason".into(), r.into());
        }
        json!({"type": kind, "lmtask": "T1347q", "data": {"customData": custom}})
    };
    events.push(review(cdevents::CHANGE_MERGED, None));
    assert_eq!(
        recognise::rows(&events)["T1347q"].stage.as_deref(),
        Some("landed")
    );
    events.push(review("dev.cdevents.change.deleted.0.1.0", None));
    assert_eq!(recognise::rows(&events)["T1347q"].stage, None);
    events.push(review(cdevents::CHANGE_ABANDONED, Some("superseded")));
    assert_eq!(
        recognise::rows(&events)["T1347q"].stage.as_deref(),
        Some("superseded")
    );
    // Costs by kind; an unknown kind shows nothing.
    let mut r = recognise::Row {
        input: Some(5),
        cost_usd: Some(1.8),
        cost_kind: Some("plan-share".into()),
        ..recognise::Row::default()
    };
    assert_eq!(
        (r.tokens().as_str(), r.cost().as_str()),
        ("tokens 5:-", "≈$1.80")
    );
    r.cost_kind = Some("api-estimate".into());
    assert_eq!(r.cost(), "≈$1.80 api");
    r.cost_kind = None;
    assert_eq!(r.cost(), "-");
}

#[test]
fn usage_fields_and_smf() {
    let map = usage().to_map();
    assert_eq!(map["gen_ai.usage.input_tokens"], 251_004);
    assert_eq!(map["liminal.cost.kind"], "exact");
    let no_kind = Usage {
        cost_usd: Some(1.0),
        ..Usage::default()
    };
    assert!(no_kind.to_map().is_empty());
    let back = Usage::from_value(&Value::Object(map));
    assert_eq!(back, usage());
    let smf = emit::smf_block(STDOUT).unwrap();
    assert_eq!(smf["fields"]["task"], "T1347q");
    assert_eq!(smf["fields"]["done-when"], "tests pass");
    assert!(!smf["text"].as_str().unwrap().contains("trailing"));
    assert!(emit::smf_block("no block").is_none());
}

#[test]
fn dispatch_needs_task_and_project() {
    let command = r#""liminal.agent":"Codex","liminal.command":["codex"]"#;
    let parse = |id: &str, extra: &str| {
        Task::parse(&format!(
            r#"{{"id":"{id}","metadata":{{{command}{extra}}}}}"#
        ))
    };
    // Shorthand: TASK::PROJECT.
    let t = parse("T1347q::Zeta", "").unwrap();
    assert_eq!(
        (t.id.as_str(), t.meta("liminal.project")),
        ("T1347q", Some("Zeta"))
    );
    let req = dispatch::request(&t, dispatch::Flags::default()).unwrap();
    assert_eq!(dispatch::route(&t, &req).project.as_deref(), Some("Zeta"));
    // The same in metadata; a sub-project after a dot.
    let t = parse("T1", r#","liminal.project":"AI M&C.Aeon""#).unwrap();
    assert!(dispatch::request(&t, dispatch::Flags::default()).is_ok());
    // Refused: no project, unknown project, conflicting halves, no task.
    let none = parse("T1", "").unwrap();
    let err = dispatch::request(&none, dispatch::Flags::default()).unwrap_err();
    assert!(err.contains("TASK::PROJECT"), "{err}");
    assert!(parse("T1::Nowhere", "").is_err());
    assert!(parse("T1::Zeta", r#","liminal.project":"Xiu""#).is_err());
    assert!(parse("::Zeta", "").is_err());
    assert!(parse("T1::", "").is_err());
    // The old flags accept the shorthand too.
    let flags = dispatch::Flags {
        task: Some("T9::Charts".into()),
        agent: Some("Grok".into()),
        program: Some("x".into()),
        ..dispatch::Flags::default()
    };
    let t = dispatch::task_from_flags(&flags).unwrap();
    assert_eq!(
        (t.id.as_str(), t.meta("liminal.project")),
        ("T9", Some("Charts"))
    );
    let flags = dispatch::Flags {
        task: Some("T9".into()),
        ..flags
    };
    let t = dispatch::task_from_flags(&flags).unwrap();
    assert!(dispatch::request(&t, flags).is_err());
}

#[test]
fn dispatch_task_makes_the_run_request() {
    let mut t = task();
    t.metadata
        .insert("liminal.command".into(), json!(["codex", "exec"]));
    let req = dispatch::request(&t, dispatch::Flags::default()).unwrap();
    assert_eq!((req.agent.as_str(), req.run_id.as_str()), ("Codex", "r1"));
    assert_eq!(req.program, "codex");
    let r = dispatch::route(&t, &req);
    assert_eq!(r, route());
    // Without a command anywhere there is no run.
    assert!(dispatch::request(&task(), dispatch::Flags::default()).is_err());
    let generated = dispatch::new_run_id("T7");
    assert!(generated.starts_with("T7-") && super::a2a::valid_id(&generated));
}

#[test]
fn dispatch_send_message_is_read_back_by_the_node() {
    let req = dispatch::SendRequest::new("codex", "T1::Zeta", "briefs/T1.md", "main").unwrap();
    let msg = req.message("me");
    assert_eq!(msg["brief"], "briefs/T1.md");
    assert_eq!(msg["base"], "main");
    let back = crate::discover::dispatch::request(&msg, 7).unwrap();
    assert_eq!(back.task, "T1::Zeta");
    assert_eq!(back.cli, "codex");
    assert_eq!(back.sender_user, "me");
}

#[test]
fn dispatch_send_refuses_unknown_agents() {
    let e = dispatch::SendRequest::new("nobody", "T1::Zeta", "b.md", "main").unwrap_err();
    assert!(e.contains("unknown agent"), "{e}");
}

#[test]
fn dispatch_send_refuses_absolute_briefs() {
    for brief in [
        "/etc/b.md",
        "\\b.md",
        "C:/b.md",
        "c:b.md",
        "\\\\host\\b.md",
        "",
    ] {
        assert!(
            dispatch::SendRequest::new("codex", "T1::Zeta", brief, "main").is_err(),
            "{brief}"
        );
    }
    for task in ["T1", "T1::", "bad id::Zeta"] {
        assert!(dispatch::SendRequest::new("codex", task, "b.md", "main").is_err());
    }
}
