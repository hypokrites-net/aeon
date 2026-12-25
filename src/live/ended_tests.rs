// SPDX-License-Identifier: BSD-3-Clause
use super::super::{
    jobs::Pick,
    render,
    tests::{empty_snapshot, fed},
};
use crate::{live::Snapshot, strike::Strikes};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

const CODEX: &str = "Codex (OpenAI)";
const ENTER: u8 = 13;

/// The view at noon UTC with these records.
fn with(records: &[Value]) -> Snapshot {
    let mut s = empty_snapshot();
    s.size = (100, 40);
    s.strikes = Arc::new(Strikes::from_events(records));
    s.outcomes = s.outcomes.judged(&s.strikes);
    s.reconcile();
    s
}

fn end(id: &str, agent: &str, task: &str, ts: &str) -> Value {
    json!({"event": "end", "run_id": id, "agent": agent, "task": task, "ts": ts, "cause": "ok"})
}

fn frame(s: &Snapshot) -> String {
    render(s).0
}

fn key(s: &mut Snapshot, key: u8) {
    assert!(!s.handle(key, Path::new("tests/fixtures/top")));
}

/// The rows of finished runs, without their marks.
fn ended(s: &Snapshot) -> Vec<String> {
    let words = ["Finished", "Struck", "Review"];
    let frame = frame(s).replace("\x1b[2m", "").replace("\x1b[22m", "");
    let lines = frame.lines().map(|l| l.trim_matches([' ', '>', '\r']));
    let mine = lines.filter(|l| words.iter().any(|w| l.starts_with(w)));
    mine.map(str::to_owned).collect()
}

/// Agents that OpenRouter serves, by every name and whether or not the
/// store knows where they ran: one line, one balance, one age.
#[test]
fn every_routed_agent_stands_under_the_one_openrouter_line() {
    let root = crate::scratch::test_dir("ended-routed");
    std::fs::create_dir_all(crate::store::ledger_dir(&root)).unwrap();
    let mut lines = Vec::new();
    for (agent, left, at) in [
        ("OpenRouter", 50., "2026-12-17T09:00:00Z"),
        ("DeepSeek-OR", 42.21, "2026-12-17T10:00:00Z"),
    ] {
        lines.push(json!({"event": "balance", "agent": agent, "usd_remaining": left, "ts": at}));
    }
    let write = |lines: &[Value]| {
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(crate::store::records_file(&root), text).unwrap();
    };
    let routed = |s: &Snapshot| {
        let frame = super::super::render(s).0;
        let names: Vec<_> = frame.lines().filter(|l| l.contains("$42.21")).collect();
        assert_eq!(names.len(), 1, "{frame}");
        assert!(names[0].contains(" OpenRouter "), "{frame}");
        assert_eq!(frame.matches("read 2h ago").count(), 1, "{frame}");
        assert!(!frame.contains("$50"), "{frame}");
        let rows = super::super::jobs::rows(s);
        let other =
            |r: &&super::super::jobs::Row| r.level == 0 && r.pick.provider().contains("-OR");
        assert!(rows.iter().find(other).is_none(), "{frame}");
    };
    let load = |s: &mut Snapshot| {
        s.strikes = crate::strike::Strikes::load(&root).unwrap();
        s.readings = crate::store::readings(&root, s.now);
    };
    // Only its balance was ever recorded.
    write(&lines);
    let mut s = empty_snapshot();
    s.size = (120, 40);
    load(&mut s);
    routed(&s);
    // It ran once, and the store does not know where; one of no roster, too.
    for name in ["DeepSeek-OR", "Later-OR"] {
        s.recorded.push(crate::instances::AgentRow {
            name: name.into(),
            client: "aider".into(),
            host: "unknown".into(),
            first_seen: "2026-12-16T10:00:00Z".into(),
            last_seen: "2026-12-16T10:00:00Z".into(),
        });
    }
    routed(&s);
    // Finished runs, by the names they carried, with the store and without.
    for (i, agent) in ["DeepSeek-OR", "deepseek", "Later-OR", "GLM"]
        .iter()
        .enumerate()
    {
        lines.push(
            json!({"event": "end", "agent": agent, "model": "m", "run_id": format!("r{i}"),
            "ts": format!("2026-12-17T11:59:{i:02}Z"), "exit": 0}),
        );
    }
    write(&lines);
    load(&mut s);
    for _ in 0..2 {
        routed(&s);
        let past = s.past();
        let past = past.of("OpenRouter");
        assert_eq!(past, ["r3", "r2", "r1", "r0"]);
        // One that runs is found by its record, for a strike.
        let start = json!({"event": "start", "run_id": "now", "agent": "deepseek",
            "task": "T7", "ts": "2026-12-17T11:59:30Z"});
        let all = std::mem::replace(&mut s.strikes, Arc::new(Strikes::from_events(&[start])));
        let job = super::super::runs::Run {
            provider: "OpenRouter".into(),
            task: Some("T7".into()),
            ..Default::default()
        };
        assert_eq!(s.job_record(&job), Some("now"));
        s.strikes = all;
        s.recorded.clear();
    }
    // What others serve stays theirs.
    for (agent, provider) in [
        ("Codex", CODEX),
        ("Grok", "Grok (xAI)"),
        ("Mystery", "Mystery"),
    ] {
        assert_eq!(s.provider_of(agent), provider);
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_record_without_an_agent_is_no_provider_but_stays_in_reach() {
    let verdict =
        json!({"event": "verdict", "run_id": "claude-T1-1", "ts": "2026-12-17T11:58:00Z"});
    let landed = json!({"event": "outcome", "run_id": "claude-T1-1", "result": "failed",
        "agent": " ", "ts": "2026-12-17T11:59:00Z"});
    let mut s = with(&[verdict.clone(), landed.clone()]);
    let text = frame(&s);
    assert!(!text.contains("Unknown") && !text.contains("T1"), "{text}");
    for code in *b"l0f" {
        key(&mut s, code);
    }
    let text = frame(&s);
    for part in [
        "Run claude-T1-1 (1/1)",
        "record incomplete: no agent named",
        "Reason:",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    // The agent is not guessed from the ID, but a later record tells it.
    let late = json!({"event": "start", "run_id": "claude-T1-1", "agent": "Codex", "task": "T1",
        "ts": "2026-12-17T11:50:00Z"});
    let mut s = with(&[verdict, landed, late]);
    assert_eq!(ended(&s), ["Finished T1  60s ago"]);
    assert!(s.past().of(CODEX).contains(&"claude-T1-1".to_owned()));
    for code in *b"l0f" {
        key(&mut s, code);
    }
    assert!(s.view.form.is_none());
    assert!(frame(&s).contains("No run is left out in all."));
}

#[test]
fn the_list_has_those_left_out_and_then_the_incomplete_runs() {
    let mut s = with(&[
        json!({"event": "outcome", "run_id": "none", "ts": "2026-12-01T00:00:00Z"}),
        end("bad", "Codex", "T2", "2026-12-02T00:00:00Z"),
        end("good", "Codex", "T3", "2026-12-02T00:00:00Z"),
        json!({"event": "strike", "run_id": "bad", "reason": "wrong", "ts": "2026-12-03T00:00:00Z"}),
    ]);
    for code in *b"l0f" {
        key(&mut s, code);
    }
    let text = frame(&s);
    assert!(
        text.contains("Run bad (1/2)") && text.contains("Count again?"),
        "{text}"
    );
    assert!(!text.contains("incomplete"), "{text}");
    key(&mut s, super::super::keys::DOWN);
    assert!(frame(&s).contains("Run none (2/2)"));
}

#[test]
fn an_old_run_alone_keeps_no_provider() {
    let s = with(&[end("a", "Mistral", "T1", "2026-12-15T12:00:00Z")]);
    assert!(!frame(&s).contains("Mistral"));
    // Today, though its own line is gone: the day begins at 00:00 UTC.
    let s = with(&[end("a", "Mistral", "T1", "2026-12-17T00:00:00Z")]);
    assert!(frame(&s).contains("Mistral") && ended(&s).is_empty());
    let s = with(&[end("a", "Mistral", "T1", "2026-12-16T23:59:59Z")]);
    assert!(!frame(&s).contains("Mistral"));
    // A flag to review keeps it, and so does a reading.
    let old = end("a", "Mistral", "T1", "2026-12-15T12:00:00Z");
    let flag = json!({"event": "flag", "flag_id": "f", "run_id": "a", "reason": "r", "by": "m"});
    let s = with(&[old.clone(), flag]);
    assert_eq!(ended(&s), ["Review T1  2d ago"]);
    assert!(frame(&s).contains("Mistral"));
    let mut s = with(&[old]);
    s.readings.insert("Mistral".into(), Default::default());
    assert!(frame(&s).contains("Mistral"));
}

#[test]
fn a_finished_run_goes_after_five_minutes_by_the_clock() {
    let runs = [
        end("a", "Codex", "T1", "2026-12-17T11:55:01Z"),
        // The landing an hour later is not its end.
        end("b", "Codex", "T2", "2026-12-17T10:55:00Z"),
        json!({"event": "outcome", "run_id": "b", "result": "landed", "ts": "2026-12-17T11:59:00Z"}),
        // A wrong clock must not keep a line for ever.
        end("c", "Codex", "T3", "2099-01-01T00:00:00Z"),
    ];
    let mut s = with(&runs);
    assert_eq!(ended(&s), ["Finished T1  299s ago"]);
    s.now += chrono::Duration::seconds(1);
    assert!(ended(&s).is_empty());
    // A struck one goes too; the next view, after a restart, says the same.
    let strike = json!({"event": "strike", "run_id": "a", "reason": "wrong",
        "ts": "2026-12-17T11:58:00Z"});
    let mut s = with(&[&runs[..], &[strike]].concat());
    assert_eq!(ended(&s), ["Struck T1  299s ago"]);
    s.now += chrono::Duration::seconds(1);
    assert!(ended(&s).is_empty());
    // Strike on the provider's row and its details still reach them.
    s.view.selected = Some(Pick::Provider(CODEX.into()));
    key(&mut s, ENTER);
    let text = frame(&s);
    assert!(text.contains("Finished runs 3") && text.contains("Finished T2  2026-12-17 10:55  b"));
    key(&mut s, ENTER);
    key(&mut s, b'f');
    assert!(frame(&s).contains("(1/3)"));
}

#[test]
fn a_flag_waits_until_it_is_decided_beside_the_last_finished_run() {
    let old = end("old", "Codex", "T1", "2026-12-10T00:00:00Z");
    let flag = json!({"event": "flag", "flag_id": "f", "run_id": "old", "reason": "r", "by": "m"});
    let new = end("new", "Codex", "T1", "2026-12-17T11:59:00Z");
    let mut s = with(&[old.clone(), flag.clone(), new.clone()]);
    assert_eq!(ended(&s), ["Review T1  7d ago", "Finished T1 (2)  60s ago"]);
    // Each row acts on its own run and names it in full.
    s.view.selected = Some(Pick::Record(CODEX.into(), "new".into()));
    assert_eq!(s.subject(), "T1 (2) by Codex");
    assert_eq!(s.feedback_label().unwrap(), "Strike");
    key(&mut s, ENTER);
    let text = frame(&s);
    assert!(
        text.contains("Finished T1 (2)") && text.contains("Run new"),
        "{text}"
    );
    key(&mut s, ENTER);
    key(&mut s, b'f');
    assert!(frame(&s).contains("Run new (1/2)"));
    let refused = json!({"event": "flag", "flag_id": "f", "run_id": "old", "status": "refused"});
    let s = with(&[old, flag, new, refused]);
    assert_eq!(ended(&s), ["Finished T1  60s ago"]);
}

#[test]
fn the_line_ends_with_the_time_since_the_end() {
    let flag = json!({"event": "flag", "flag_id": "f", "run_id": "a", "reason": "r", "by": "m"});
    let mut s = with(&[end("a", "Codex", "T1", "2026-12-17T11:59:18Z"), flag]);
    let noon = s.now;
    // The other clock is ahead, then each refresh counts on.
    for (at, said) in [
        (-60, "0s"),
        (0, "42s"),
        (2, "44s"),
        (258, "300s"),
        (259, "5m"),
        (700, "12m"),
        (3 * 3600, "3h"),
    ] {
        s.now = noon + chrono::Duration::seconds(at);
        assert_eq!(ended(&s), [format!("Review T1  {said} ago")]);
    }
}

#[test]
fn a_narrow_screen_shortens_the_name_and_keeps_the_time() {
    let run = json!({"event": "end", "run_id": "a", "agent": "Codex", "cause": "ok",
        "title": "A parser for every table", "ts": "2026-12-17T11:59:18Z"});
    let s = with(&[run]);
    let line = |width| s.record_lines("a", &["a"], 2, width);
    assert_eq!(line(60), ["  Finished A parser for every table  42s ago"]);
    assert_eq!(line(30), ["  Finished A parse...  42s ago"]);
    assert_eq!(line(22), ["  Finished A  42s ago"]);
}

#[test]
fn a_finished_line_says_what_its_run_was() {
    let mut run = end("a", "Codex", "T1", "2026-12-17T11:59:18Z");
    run["title"] = "T1: tide tables".into();
    let review = json!({"event": "verdict", "run_id": "a", "reviewer": "Marlin",
        "ts": "2026-12-17T11:59:30Z"});
    let mut s = with(&[run, review]);
    // The number stands there once.
    assert_eq!(ended(&s), ["Finished T1: tide tables  42s ago"]);
    let line = |width| s.record_lines("a", &["a"], 2, width);
    assert_eq!(line(32), ["  Finished T1: tide...  42s ago"]);
    s.view.selected = Some(Pick::Record(CODEX.into(), "a".into()));
    key(&mut s, ENTER);
    let text = frame(&s);
    assert!(text.contains("Finished T1: tide tables  42s ago"), "{text}");
    assert!(text.contains("Codex  reviewed by Marlin  ended"), "{text}");
    key(&mut s, ENTER);
    s.view.selected = Some(Pick::Provider(CODEX.into()));
    key(&mut s, ENTER);
    let text = frame(&s);
    let listed = "Finished T1: tide tables  2026-12-17 11:59  a";
    assert!(text.contains(listed), "{text}");
}

#[test]
fn a_run_is_named_by_its_number_its_title_or_the_start_of_its_id() {
    let name = |r: Value| super::named("0123456789abcdef", &r);
    assert_eq!(name(json!({"task": "T1813"})), "T1813");
    assert_eq!(
        name(json!({"task": "T1347q::Zeta", "title": "x"})),
        "T1347q"
    );
    assert_eq!(name(json!({"title": "Parser"})), "Parser");
    assert_eq!(
        name(json!({"task": "tidy up", "title": "Parser"})),
        "Parser"
    );
    assert_eq!(name(json!({"task": "tidy up"})), "tidy up");
    assert_eq!(name(json!({"task": " "})), "01234567");
    let long = name(json!({"title": "a long title ".repeat(9)}));
    assert!(
        long.len() <= 40 && long.starts_with("a long") && long.ends_with("..."),
        "{long}"
    );
}

#[test]
fn a_running_provider_stays_whatever_ended() {
    let mut s = fed(
        &[(
            1,
            "Codex",
            "codex",
            None,
            None,
            Some("T9"),
            "2026-12-17T11:00:00Z",
        )],
        &[],
    );
    s.size = (100, 40);
    let old = end("a", "Codex", "T1", "2026-12-15T12:00:00Z");
    s.strikes = Arc::new(Strikes::from_events(&[old]));
    s.reconcile();
    assert!(frame(&s).contains("T9") && ended(&s).is_empty());
}

/// With very many records a key would wait for this each time.
#[test]
fn the_order_of_the_runs_is_made_once_for_the_records_that_were_read() {
    let run = |i: i64, agent: &str| {
        let ended = 1_797_508_800 - 86_400 * i;
        let ended = chrono::DateTime::from_timestamp(ended, 0).unwrap();
        end(
            &format!("r{i}"),
            agent,
            &format!("T{i}"),
            &ended.to_rfc3339(),
        )
    };
    let start = |id: &str, agent: &str| json!({"event": "start", "run_id": id, "agent": agent, "task": "T9"});
    let mut records: Vec<_> = (0..9).map(|i| run(i, "Codex")).collect();
    records.push(start("now", "Codex"));
    let mut s = with(&records);
    let past = s.past();
    assert_eq!(past.of(CODEX)[..3], ["r0", "r1", "r2"]);
    assert_eq!(past.open, ["now"]);
    for code in *b"jk\r\rssppllj" {
        key(&mut s, code);
        frame(&s);
    }
    assert!(Arc::ptr_eq(&past, &s.past()));
    // Other records, and an agent that turns out to be served elsewhere.
    records.push(run(-1, "Mystery"));
    s.strikes = Arc::new(Strikes::from_events(&records));
    assert_eq!(s.past().of("Mystery"), ["r-1"]);
    let at = "2026-12-17T11:00:00Z";
    let routed = (1, "Mystery", "codex", None, None, None, at);
    s.recorded = fed(&[routed], &[]).recorded;
    assert!(s.past().of("Mystery").is_empty());
    assert_eq!(s.past().of(CODEX)[0], "r-1");
}

#[test]
fn a_longer_list_of_finished_runs_says_which_of_them_it_shows() {
    let run = |i: usize| end(&format!("r{i}"), "Codex", "T1", "2026-12-17T10:00:00Z");
    let runs: Vec<_> = (0..23).map(run).collect();
    let lines = with(&runs).ended_list(CODEX);
    assert_eq!(lines.len(), 22, "{lines:#?}");
    assert_eq!(lines[0], "Finished runs 23");
    let last = "runs 1-20 of 23 · Strike goes through all of them";
    assert_eq!(lines[21], last);
    // All of them in sight: nothing is said.
    let lines = with(&runs[..20]).ended_list(CODEX);
    assert_eq!(lines.len(), 21, "{lines:#?}");
    assert!(lines.iter().all(|l| !l.contains(" of ")), "{lines:#?}");
}

#[test]
fn what_just_ended_stands_in_the_block_of_its_number() {
    for (task, first) in [("T7", false), ("tidy up", true)] {
        let mut s = fed(
            &[
                (
                    1,
                    "Codex",
                    "codex",
                    None,
                    None,
                    Some("T9"),
                    "2026-12-17T11:58:26Z",
                ),
                (
                    2,
                    "Codex",
                    "codex",
                    None,
                    None,
                    None,
                    "2026-12-17T11:58:26Z",
                ),
            ],
            &[],
        );
        s.size = (100, 40);
        let records = [end("r1", "Codex", task, "2026-12-17T11:59:00Z")];
        s.strikes = Arc::new(Strikes::from_events(&records));
        s.outcomes = s.outcomes.judged(&s.strikes);
        s.reconcile();
        let rows = super::super::jobs::rows(&s);
        let at = |pick: Pick| rows.iter().position(|r| r.pick == pick).unwrap();
        let ended = at(Pick::Record(CODEX.into(), "r1".into()));
        let job = |id: &str| at(Pick::Job(CODEX.into(), id.into()));
        assert_eq!(ended < job("2"), first, "{task}");
        assert!(ended < job("1") && job("2") < job("1"), "{task}");
    }
}
