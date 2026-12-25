// SPDX-License-Identifier: BSD-3-Clause
//! Recorded runs against golden JSON (tests/fixtures/protocol), the event
//! log and liminal-net's test transport. Nothing starts a process.
//! `AEON_BLESS=1` rewrites the golden files.
use super::a2a::{Task, TaskState};
use super::bus::testing::Scratch;
use super::bus::{EventLog, Memory, Net, Sink, Subscriber};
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
        title: None,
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
        asleep: false,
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
        record: None,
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

/// Windows tools write other encodings, and only the end of a log is read.
#[test]
fn the_result_is_found_behind_bytes_that_are_not_utf8() {
    let dir = crate::scratch::test_dir("protocol-result");
    let log = dir.join("stdout.log");
    let result = |before: &[u8], after: &[u8]| {
        let block = b"\nSMF/1\nresult: done\n\n";
        std::fs::write(&log, [before, block, after].concat()).unwrap();
        let done = dispatch::finish_from_logs(&dir, &task(), &outcome(0));
        done.result.map(|r| r["fields"]["result"].clone())
    };
    let want = Some(json!("done"));
    assert_eq!(result(b"caf\xe9", b""), want);
    // Also when the block is far from the end, and on a part's first line.
    let long = vec![b'x'; 300 << 10];
    assert_eq!(result(&long, &long), want);
    let rest = (256 << 10) - "result: done\n\n".len();
    assert_eq!(result(&long, &vec![b'x'; rest]), want);
}

#[test]
fn a_change_is_told_where_work_lands_on_another_branch_than_main() {
    let git = |args: &[&str]| {
        let said = match args {
            ["rev-parse", "--abbrev-ref", _] => "topic",
            ["rev-parse", "--verify", _, "refs/heads/master"] => "b",
            ["rev-parse", "HEAD"] => "c",
            ["merge-base", "HEAD", "refs/heads/master"] => "b",
            ["rev-list", "--count", "b..HEAD"] => "2",
            ["diff", "--numstat", "b", "HEAD"] => "3\t1\tsrc/a.rs",
            _ => return None,
        };
        Some(said.to_owned())
    };
    let change = emit::change_of(git, None).unwrap();
    assert_eq!(
        (&change["commits"], &change["added"]),
        (&json!(2), &json!(3))
    );
}

#[test]
fn rerun_publishes_change_updated() {
    let first = completed_run(Vec::new(), false);
    let dir = crate::scratch::test_dir("protocol-rerun");
    let log = dir.join("events.jsonl");
    assert!(!emit::is_rerun(&dir, "T1347q"));
    let lines: String = first.iter().map(|e| format!("{e}\n")).collect();
    std::fs::write(&log, lines).unwrap();
    assert!(emit::is_rerun(&dir, "T1347q"));
    assert!(!emit::is_rerun(&dir, "T1348"));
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
    assert_eq!(emit::final_state(&stopped), TaskState::Canceled);
}

#[test]
fn stage_events_match_golden() {
    let cases: [(&str, &str, Detail); 6] = [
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
            "change-merged-told-later",
            "change.merged",
            Detail {
                reviewer: Some("Marlin".into()),
                at: Some("2026-12-21T08:00:00Z".into()),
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

/// `--title` of a run, or `liminal.title` of its task: in each of its events.
#[test]
fn a_run_says_in_each_event_what_it_is_called() {
    let made = |title: Option<&str>| {
        let flags = dispatch::Flags {
            task: Some("T9::Charts".into()),
            run_id: Some("r9".into()),
            agent: Some("Grok".into()),
            title: title.map(str::to_owned),
            program: Some("x".into()),
            ..dispatch::Flags::default()
        };
        let task = dispatch::task_from_flags(&flags)?;
        let req = dispatch::request(&task, flags)?;
        let memory = Memory::default();
        let sinks: Vec<Box<dyn Sink>> = vec![Box::new(memory.clone())];
        let mut e = Emitter::new(task.clone(), dispatch::route(&task, &req), clock(), sinks);
        emit::start(&mut e, &[]);
        emit::finish(&mut e, TaskState::Completed, &finished(), false);
        Ok::<_, String>(memory.events())
    };
    let secret = format!("sk-ant-{}", "a1B2c3D4".repeat(6));
    let events = made(Some(&format!(" tide tables {secret} "))).unwrap();
    assert!(events.len() > 5);
    for event in events {
        let title = event["lmtitle"].as_str().unwrap();
        assert!(
            title.starts_with("tide tables ") && !title.contains("a1B2"),
            "{title}"
        );
    }
    assert!(
        made(None)
            .unwrap()
            .iter()
            .all(|e| e.get("lmtitle").is_none())
    );
    for wrong in ["", " ", "two\nlines", &"x".repeat(501)] {
        let why = made(Some(wrong)).unwrap_err();
        assert!(why.starts_with("the title: expected 1 to 500"), "{why}");
    }
}

#[test]
fn a_reviewer_and_a_time_are_only_taken_where_they_mean_something() {
    let event = |kind: &str, say: &dyn Fn(&mut EventRequest) -> Result<(), String>| {
        let mut req = EventRequest {
            kind: kind.into(),
            task: "T5".into(),
            ..EventRequest::default()
        };
        req.detail.outcome = (kind == "testcaserun.finished").then(|| "success".into());
        req.detail.reason = (kind == "change.abandoned").then(|| "rejected".into());
        say(&mut req)?;
        dispatch::event(&req, vec![], clock())
    };
    for (name, _) in cdevents::NAMES {
        let judged = !name.ends_with("created") && !name.ends_with("updated");
        let judged = judged && !name.ends_with("started");
        let said = event(name, &|req| req.reviewer(" Marlin "));
        assert_eq!(said.is_ok(), judged, "{name}: {said:?}");
        if let Ok(e) = said {
            assert_eq!(e["data"]["customData"]["liminal.reviewer"], "Marlin");
        }
        let said = event(name, &|req| req.at("2026-12-21T09:00:00+01:00"));
        assert_eq!(said.is_ok(), *name == "change.merged", "{name}: {said:?}");
        if let Ok(e) = said {
            let at = &e["data"]["customData"]["liminal.at"];
            assert_eq!(*at, "2026-12-21T08:00:00Z");
        }
    }
    let why = event("change.merged", &|req| req.reviewer("")).unwrap_err();
    assert!(why.starts_with("the reviewer: "), "{why}");
    // Without its zone nobody knows which moment is meant.
    for wrong in ["yesterday", "2026-12-21T09:00:00", "2026-12-21"] {
        let why = event("change.merged", &|req| req.at(wrong)).unwrap_err();
        assert!(why.starts_with("--at: expected RFC3339"), "{why}");
    }
}

#[test]
fn a_run_did_not_land_later_than_now_or_before_it_ended() {
    let root = crate::scratch::test_dir("landed-when");
    let dir = crate::store::ledger_dir(&root);
    std::fs::create_dir_all(&dir).unwrap();
    let lines = [
        json!({"event": "start", "run_id": "ended", "ts": "2026-12-21T07:00:00Z"}),
        json!({"event": "end", "run_id": "ended", "ts": "2026-12-21T08:00:00.700Z", "exit": 0}),
        // It was noticed then that nothing is left of it.
        json!({"event": "end", "run_id": "lost", "ts": "2026-12-21T09:00:00Z", "reason": "lost"}),
        // Its first landing was told late: that is no end.
        json!({"event": "outcome", "run_id": "no-end", "result": "landed",
            "ts": "2026-12-21T09:30:00Z"}),
    ];
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(dir.join("a.jsonl"), text).unwrap();
    let now = "2026-12-21T10:00:00Z".parse().unwrap();
    let ask = |run: Option<&str>, at: Option<&str>| {
        let mut req = EventRequest {
            run: run.map(str::to_owned),
            ..EventRequest::default()
        };
        if let Some(at) = at {
            req.at(at).unwrap();
        }
        req.timely(&root, now)
    };
    let ended = Some("ended");
    for (run, at) in [
        (ended, None),
        (ended, Some("2026-12-21T08:00:00Z")),
        (ended, Some("2026-12-21T10:00:00Z")),
        (Some("lost"), Some("2026-12-21T06:00:00Z")),
        (Some("no-end"), Some("2026-12-21T06:00:00Z")),
        (Some("unknown"), Some("2026-12-21T06:00:00Z")),
        (None, Some("2026-12-21T06:00:00Z")),
    ] {
        assert_eq!(ask(run, at), Ok(()), "{run:?} {at:?}");
    }
    for run in [ended, None] {
        let why = ask(run, Some("2026-12-21T10:00:01Z")).unwrap_err();
        assert_eq!(why, "--at 2026-12-21T10:00:01Z is later than now");
    }
    let why = ask(ended, Some("2026-12-21T07:59:59Z")).unwrap_err();
    assert_eq!(
        why,
        "--at 2026-12-21T07:59:59Z is before the run ended, at 2026-12-21T08:00:00.700Z"
    );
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
    let root = scratch.0.join("state");
    let log = root.join("events.jsonl");
    let events = completed_run(vec![Box::new(net), Box::new(EventLog(root.clone()))], false);
    assert_eq!(sub.received(), events);
    let stored = crate::ledger::source::events(&root).unwrap();
    assert_eq!(stored.len(), events.len());
    // The log is canonical JSON, one event per line, with its place in the
    // chain beside what the event says.
    let text = std::fs::read_to_string(&log).unwrap();
    for ((line, stored), event) in text.lines().zip(&stored).zip(&events) {
        assert_eq!(line, canonical::text(stored));
        assert!(stored["lmseq"].is_u64() && super::cloudevent::valid(stored));
        let said = crate::identity::bare(stored.clone());
        assert_eq!(canonical::text(&said), canonical::text(event));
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
    // Refused: no project, no project name, conflicting halves, no task.
    let none = parse("T1", "").unwrap();
    let err = dispatch::request(&none, dispatch::Flags::default()).unwrap_err();
    assert!(err.contains("ID::PROJECT"), "{err}");
    assert!(err.contains("T1::Website"), "{err}");
    let err = parse("T1::a/b", "").unwrap_err();
    assert!(err.contains("a/b") && err.contains("T12::Website"), "{err}");
    assert!(parse("T1", r#","liminal.project":"a/b""#).is_err());
    for id in ["T1", "T1::Zeta"] {
        assert!(parse(id, r#","liminal.project":7"#).is_err());
    }
    assert!(parse("T1::Zeta", r#","liminal.project":"Xiu""#).is_err());
    // One project in both places, whatever its case.
    let t = parse("T1::Zeta", r#","liminal.project":" zeta""#).unwrap();
    assert_eq!(t.meta("liminal.project"), Some("Zeta"));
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

/// `--orchestrator` and `--for`: the task is signed before the run is there.
#[test]
fn the_orchestrator_of_a_task_is_recorded_with_its_signature() {
    let root = crate::scratch::test_dir("dispatch-created");
    let keys = crate::sign::system(&root);
    let run = |id: &str, orchestrator: Option<&str>, person: Option<&str>| {
        let flags = dispatch::Flags {
            task: Some("T9::Charts".into()),
            run_id: Some(id.into()),
            agent: Some("Grok".into()),
            orchestrator: orchestrator.map(str::to_owned),
            person: person.map(str::to_owned),
            program: Some("x".into()),
            ..dispatch::Flags::default()
        };
        let task = dispatch::task_from_flags(&flags).unwrap();
        let req = dispatch::request(&task, flags).unwrap();
        dispatch::created(&root, &*keys, &task, &req)
    };
    assert_eq!(run("plain", None, None), None);
    assert!(!crate::store::records_file(&root).exists());
    let why = run("early", Some("orch"), None).unwrap();
    assert!(why.starts_with("orch has no identity"), "{why}");
    for words in [
        "create Ana --kind person",
        "create orch --kind orchestrator --model big-1",
    ] {
        let words = words.split(' ').map(Into::into);
        let end = ["--root".into(), root.as_os_str().to_owned()];
        crate::identity::execute(words.chain(end).collect()).unwrap();
    }
    assert_eq!(run("r1", Some("orch"), None), None);
    assert_eq!(run("r2", Some("orch"), Some("Ana")), None);
    let why = run("r3", Some("orch"), Some("Ben")).unwrap();
    assert_eq!(why, "Ben is no person with an identity here");
    let strikes = crate::strike::Strikes::load(&root).unwrap();
    assert_eq!(strikes.book.origin("r1"), Some(("orch", "Ana")));
    assert_eq!(strikes.book.origin("r2"), Some(("orch", "Ana")));
    assert_eq!(strikes.book.origin("r3"), None);
}

/// Any project runs, and the names in use before any was free still do.
#[test]
fn a_run_takes_every_project_name() {
    for project in [
        "Website",
        "my shop",
        "R&D",
        "R&D.Tools",
        "SOME-NET",
        "linux-utilities",
    ] {
        let flags = dispatch::Flags {
            task: Some(format!("T9::{project}")),
            agent: Some("Grok".into()),
            program: Some("x".into()),
            ..dispatch::Flags::default()
        };
        let task = dispatch::task_from_flags(&flags).unwrap();
        let req = dispatch::request(&task, flags).unwrap();
        let route = dispatch::route(&task, &req);
        assert_eq!(route.project.as_deref(), Some(project));
    }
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
    let msg = req.message();
    assert_eq!(msg["brief"], "briefs/T1.md");
    assert_eq!(msg["base"], "main");
    let back = crate::discover::dispatch::request(&msg, 7).unwrap();
    assert_eq!(back.task, "T1::Zeta");
    assert_eq!(back.cli, "codex");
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
    for task in ["T1", "T1::", "T1::a/b", "bad id::Zeta"] {
        assert!(dispatch::SendRequest::new("codex", task, "b.md", "main").is_err());
    }
}
