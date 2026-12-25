// SPDX-License-Identifier: BSD-3-Clause
//! Made-up homes in the temp dir; no process is started.
use super::*;
use serde_json::json;

const SESSION: &str = "aaaa1111-0000-4000-8000-000000000001";
const START: u64 = 134_000_000_000_000_001;

struct Home(crate::scratch::Scratch);

fn now() -> Time {
    crate::clock::now()
}

fn lines(rows: &[Value]) -> String {
    rows.iter().map(|r| format!("{r}\n")).collect()
}

fn assistant(id: &str, model: &str, stop: &str, tokens: (u64, u64)) -> Value {
    json!({"type": "assistant", "timestamp": "2026-12-20T10:05:00Z", "effort": "medium",
        "message": {"id": id, "model": model, "stop_reason": stop,
            "content": [{"type": "text", "text": "SECRET"}],
            "usage": {"input_tokens": tokens.0, "cache_creation_input_tokens": 0,
                "cache_read_input_tokens": 900, "output_tokens": tokens.1}}})
}

fn result() -> Value {
    json!({"type": "user", "timestamp": "2026-12-20T10:06:00Z",
        "message": {"role": "user", "content": "SECRET"}})
}

impl Home {
    /// A home with one session process, pid 41, in `/w/proj.x`.
    fn new() -> Self {
        let home = Self(crate::scratch::test_dir("claude-live"));
        fs::create_dir_all(home.0.join("sessions")).unwrap();
        fs::create_dir_all(home.agents()).unwrap();
        home.session(json!({"pid": 41, "sessionId": SESSION, "cwd": "/w/proj.x",
            "procStart": START.to_string(), "name": "Example work", "status": "busy"}));
        home.transcript(&[
            assistant("m1", "model-old", "end_turn", (1, 1)),
            assistant("m2", "model-new", "tool_use", (10, 5)),
            assistant("m2", "model-new", "tool_use", (10, 7)),
            result(),
        ]);
        home
    }
    fn project(&self) -> PathBuf {
        self.0.join("projects").join("-w-proj-x")
    }
    fn agents(&self) -> PathBuf {
        self.project().join(SESSION).join("subagents")
    }
    fn session(&self, v: Value) {
        fs::write(self.0.join("sessions/41.json"), v.to_string()).unwrap();
    }
    fn transcript(&self, rows: &[Value]) {
        fs::write(self.project().join(format!("{SESSION}.jsonl")), lines(rows)).unwrap();
    }
    fn agent(&self, id: &str, meta: Value, rows: &[Value]) -> PathBuf {
        let log = self.agents().join(format!("agent-{id}.jsonl"));
        fs::write(&log, lines(rows)).unwrap();
        fs::write(
            self.agents().join(format!("agent-{id}.meta.json")),
            meta.to_string(),
        )
        .unwrap();
        log
    }
    fn read(&self) -> Vec<Live> {
        self.read_with(&mut Reader::new(self.0.clone()), START, None)
    }
    fn read_with(&self, r: &mut Reader, start: u64, began: Option<Time>) -> Vec<Live> {
        r.read(&BTreeMap::from([(41, Process { start, began })]), now())
    }
}

fn ids(rows: &[Live]) -> Vec<&str> {
    rows[0].agents.iter().map(|a| a.id.as_str()).collect()
}

fn open(description: &str) -> Value {
    json!({"description": description, "agentType": "general", "model": "model-asked",
        "effort": "low", "spawnDepth": 1})
}

fn working() -> Vec<Value> {
    vec![
        // Copied in from the parent, with its older time.
        json!({"type": "attachment", "timestamp": "2026-12-20T04:00:00Z"}),
        json!({"type": "user", "timestamp": "2026-12-20T10:00:00Z", "message": {"content": "SECRET"}}),
        assistant("a", "model-sub", "tool_use", (100, 20)),
        result(),
    ]
}

#[test]
fn a_session_shows_the_model_in_use_and_its_working_subagents() {
    let home = Home::new();
    home.agent("one", open("Example coder: T77001 parser"), &working());
    let rows = home.read();
    let s = &rows[0];
    assert_eq!((s.pid, s.name.as_deref()), (41, Some("Example work")));
    assert_eq!(s.status.as_deref(), Some("busy"));
    assert_eq!(s.model.as_deref(), Some("model-new"));
    assert_eq!(s.effort.as_deref(), Some("medium"));
    // m2 was written twice: its newest usage counts once.
    assert_eq!(s.tokens, Some((11, 8)));
    let a = &s.agents[0];
    assert_eq!(
        a.description.as_deref(),
        Some("Example coder: T77001 parser")
    );
    assert_eq!(a.model.as_deref(), Some("model-sub"));
    assert_eq!(a.effort.as_deref(), Some("medium"));
    assert_eq!(a.tokens, Some((100, 20)));
    assert_eq!(a.began, "2026-12-20T10:00:00Z".parse().ok());
    assert!(!format!("{rows:?}").contains("SECRET"));
}

#[test]
fn a_reused_pid_is_not_the_files_session() {
    let home = Home::new();
    let mut r = Reader::new(home.0.clone());
    assert_eq!(home.read_with(&mut r, START, None).len(), 1);
    assert!(home.read_with(&mut r, START + 1, None).is_empty());
    // No readable procStart: startedAt must agree with the process.
    let began = now();
    home.session(json!({"pid": 41, "sessionId": SESSION, "cwd": "/w/proj.x",
        "startedAt": began.timestamp_millis()}));
    assert_eq!(home.read_with(&mut r, 5, Some(began)).len(), 1);
    let other = began - Duration::hours(1);
    assert!(home.read_with(&mut r, 5, Some(other)).is_empty());
    assert!(home.read_with(&mut r, 5, None).is_empty());
    // The pid inside must be the file's.
    home.session(json!({"pid": 42, "sessionId": SESSION, "procStart": START.to_string()}));
    assert!(home.read().is_empty());
}

#[test]
fn finished_subagents_are_not_running() {
    let home = Home::new();
    home.agent("live", open("live"), &working());
    let mut done = open("done");
    done["finished"] = json!(true);
    home.agent("marked", done.clone(), &working());
    let mut stopped = open("stopped");
    stopped["stoppedByUser"] = json!(true);
    home.agent("stopped", stopped, &working());
    // No mark (an older version), but the newest record ends the turn.
    let mut said = working();
    said.push(assistant("b", "model-sub", "end_turn", (1, 1)));
    home.agent("said", open("said"), &said);
    let mut handed = working();
    let mut last = result();
    last["toolEndsTurn"] = json!(true);
    handed.push(last);
    home.agent("handed", open("handed"), &handed);
    // Silent for longer than any tool call.
    let log = home.agent("silent", open("silent"), &working());
    let old = SystemTime::now() - std::time::Duration::from_secs(SILENT_S as u64 + 5);
    let touch = |p: &Path, t| {
        fs::File::options()
            .append(true)
            .open(p)
            .unwrap()
            .set_modified(t)
            .unwrap()
    };
    touch(&log, old);
    assert_eq!(ids(&home.read()), ["live"]);
    // Marked finished, then resumed: its log is newer than the mark.
    let log = home.agent("marked", done, &working());
    touch(&log, SystemTime::now() + std::time::Duration::from_secs(30));
    assert_eq!(ids(&home.read()), ["live", "marked"]);
}

#[test]
fn a_subagent_of_an_earlier_process_is_not_running() {
    let home = Home::new();
    home.agent("left", open("left"), &working());
    let mut r = Reader::new(home.0.clone());
    let before = now() - Duration::minutes(1);
    assert_eq!(ids(&home.read_with(&mut r, START, Some(before))), ["left"]);
    let after = now() + Duration::minutes(1);
    assert!(
        home.read_with(&mut r, START, Some(after))[0]
            .agents
            .is_empty()
    );
}

#[test]
fn missing_partial_and_changed_files_are_tolerated() {
    let home = Home::new();
    let log = home.agent("one", open("one"), &working());
    // Half a record at the end, a damaged one, a field of another type.
    let mut text = lines(&working());
    text.push_str("{\"type\": \"assistant\", bad\n");
    text.push_str("{\"type\":\"assistant\",\"effort\":7,\"message\":{\"id\":\"b\",\"model\":\"model-b\",\"stop_reason\":\"tool_use\",\"usage\":\"none\"}}\n");
    text.push_str("{\"type\":\"assistant\",\"message\":{\"mod");
    fs::write(&log, text).unwrap();
    fs::write(home.agents().join("agent-bad.meta.json"), "{\"descr").unwrap();
    fs::write(home.agents().join("agent-nolog.meta.json"), "{}").unwrap();
    fs::write(home.0.join("sessions/43.json"), "{").unwrap();
    let a = &home.read()[0].agents;
    assert_eq!(a.len(), 1);
    assert_eq!(a[0].model.as_deref(), Some("model-b"));
    // The effort was not read, so the one asked for shows.
    assert_eq!(a[0].effort.as_deref(), Some("low"));
    assert_eq!(a[0].tokens, Some((100, 20)));
    // No transcript yet: the session still shows.
    fs::remove_file(home.project().join(format!("{SESSION}.jsonl"))).unwrap();
    let rows = home.read();
    assert_eq!((rows.len(), rows[0].model.as_deref()), (1, None));
    // No home at all.
    let none = Home(crate::scratch::test_dir("claude-absent"));
    fs::remove_dir_all(&none.0).unwrap();
    assert!(none.read().is_empty());
    // An id that is no plain name opens nothing.
    home.session(json!({"pid": 41, "sessionId": "../x", "procStart": START.to_string()}));
    assert_eq!(home.read()[0].model, None);
}

#[test]
fn a_refresh_reads_only_what_was_added() {
    use std::io::Write;
    let home = Home::new();
    let log = home.agent("one", open("one"), &working());
    let mut r = Reader::new(home.0.clone());
    home.read_with(&mut r, START, None);
    let at = r.logs[&log].offset;
    assert_eq!(at, fs::metadata(&log).unwrap().len());
    let mut file = fs::File::options().append(true).open(&log).unwrap();
    // One whole record and the first bytes of the next.
    let whole = lines(&[result()]);
    let next = whole.clone() + &lines(&[assistant("z", "model-next", "tool_use", (5, 5))]);
    let (head, tail) = next.split_at(whole.len() + 40);
    file.write_all(head.as_bytes()).unwrap();
    let rows = home.read_with(&mut r, START, None);
    assert_eq!(rows[0].agents[0].model.as_deref(), Some("model-sub"));
    let read = at + whole.len() as u64;
    assert_eq!(r.logs[&log].offset, read, "a half line waits");
    file.write_all(tail.as_bytes()).unwrap();
    let rows = home.read_with(&mut r, START, None);
    assert_eq!(rows[0].agents[0].model.as_deref(), Some("model-next"));
    assert_eq!(rows[0].agents[0].tokens, Some((105, 25)));
    // A log replaced by a shorter one starts over.
    drop(file);
    fs::write(&log, lines(&working()[..3])).unwrap();
    let rows = home.read_with(&mut r, START, None);
    assert_eq!(rows[0].agents[0].tokens, Some((100, 20)));
}

#[test]
fn an_agent_at_rest_is_looked_at_every_ten_seconds() {
    let home = Home::new();
    let done = || json!({"finished": true, "spawnDepth": 1});
    let log = home.agent("one", done(), &working());
    let mut r = Reader::new(home.0.clone());
    let live = BTreeMap::from([(
        41,
        Process {
            start: START,
            began: None,
        },
    )]);
    let mut at = |after: i64| {
        let rows = r.read(&live, now() + Duration::seconds(after));
        rows[0].agents.len()
    };
    let write = |file: &Path, time: SystemTime| {
        let file = fs::File::options().write(true).open(file).unwrap();
        file.set_modified(time).unwrap();
    };
    let meta = home.agents().join("agent-one.meta.json");
    let base = SystemTime::from(now());
    write(&meta, base);
    write(&log, base);
    assert_eq!(at(0), 0);
    // It was given more to do and writes again.
    write(&log, base + std::time::Duration::from_secs(60));
    assert_eq!([at(9), at(10), at(11)], [0, 1, 1]);
    // Finished again, and then the metadata says otherwise: seen at once.
    write(&meta, base + std::time::Duration::from_secs(60));
    assert_eq!(at(12), 0);
    fs::write(&meta, "{}").unwrap();
    assert_eq!(at(13), 1);
}

#[test]
fn a_large_log_is_read_from_its_tail_and_not_summed() {
    let home = Home::new();
    let path = home.project().join(format!("{SESSION}.jsonl"));
    let file = fs::File::create(&path).unwrap();
    // A sparse start stands for the old part, never read.
    file.set_len(WHOLE + 10).unwrap();
    drop(file);
    let mut text = String::from("\n");
    text.push_str(&lines(&[
        assistant("m", "model-tail", "tool_use", (1, 1)),
        json!({"type": "assistant", "message": {"model": "<synthetic>"}}),
        json!({"type": "assistant", "isSidechain": true,
            "message": {"model": "model-side"}}),
        // Longer than the first tail: the second one reaches past it.
        json!({"type": "user", "message": {"content": "x".repeat(300 << 10)}}),
    ]));
    use std::io::Write;
    fs::File::options()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    let mut r = Reader::new(home.0.clone());
    let rows = home.read_with(&mut r, START, None);
    assert_eq!(rows[0].model.as_deref(), Some("model-tail"));
    assert_eq!(rows[0].tokens, None);
}

#[test]
fn a_workflows_agents_and_another_projects_log_are_found() {
    let home = Home::new();
    let dir = home.agents().join("workflows/wf_1");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("agent-w.jsonl"), lines(&working())).unwrap();
    fs::write(dir.join("agent-w.meta.json"), "{\"spawnDepth\":2}").unwrap();
    // The session moved: its cwd no longer names the folder.
    home.session(json!({"pid": 41, "sessionId": SESSION, "cwd": "/elsewhere",
        "procStart": START.to_string()}));
    let rows = home.read();
    assert_eq!(ids(&rows), ["w"]);
    assert_eq!(rows[0].agents[0].depth, 2);
}

#[test]
fn a_turn_is_judged_by_the_tools_it_used() {
    let prompt = |id: &str| {
        json!({"type": "user", "promptId": id,
            "message": {"role": "user", "content": "SECRET run Bash"}})
    };
    let tool = |name: &str| {
        json!({"type": "assistant", "message": {"id": "m", "model": "model-a",
            "stop_reason": "tool_use", "content": [
                {"type": "thinking", "thinking": "SECRET"},
                {"type": "tool_use", "name": name, "input": {"command": "SECRET"}}]}})
    };
    let answer = |id: &str| {
        json!({"type": "user", "promptId": id, "message": {"role": "user",
            "content": [{"type": "tool_result", "content": "SECRET"}]}})
    };
    let end = || assistant("e", "model-a", "end_turn", (1, 1));
    let home = Home::new();
    let turn = |rows: &[Value]| {
        home.transcript(rows);
        let live = Process {
            start: START,
            began: None,
        };
        let rows = Reader::new(home.0.clone()).read(&BTreeMap::from([(41, live)]), now());
        assert!(!format!("{rows:?}").contains("SECRET"));
        rows[0].turn
    };
    let ran = Some(Turn::Work("ran a command"));
    let changed = Some(Turn::Work("changed a file"));
    let chat = Some(Turn::Chat);
    // Only talk, reading, a search or a tool nobody knows.
    assert_eq!(turn(&[prompt("a"), end()]), chat);
    for name in ["Read", "Grep", "Glob", "WebSearch", "mcp__x__run_command"] {
        assert_eq!(
            turn(&[prompt("a"), tool(name), answer("a")]),
            chat,
            "{name}"
        );
    }
    for name in ["Bash", "PowerShell"] {
        assert_eq!(turn(&[prompt("a"), tool(name)]), ran, "{name}");
    }
    for name in ["Edit", "Write", "NotebookEdit"] {
        assert_eq!(turn(&[prompt("a"), tool(name)]), changed, "{name}");
    }
    let agent = Some(Turn::Work("started a background agent"));
    assert_eq!(turn(&[prompt("a"), tool("Agent")]), agent);
    // It stays so for the rest of the turn and after it, until the next.
    let did = [prompt("a"), tool("Bash"), answer("a"), tool("Read"), end()];
    assert_eq!(turn(&did), ran);
    let next: Vec<_> = did.iter().cloned().chain([prompt("b"), end()]).collect();
    assert_eq!(turn(&next), chat);
    // Older logs name no prompt: one after the end of a turn begins the next.
    let old = |v: Value| {
        let mut v = v;
        v.as_object_mut().unwrap().remove("promptId");
        v
    };
    let mut rows: Vec<_> = did.iter().cloned().map(old).collect();
    assert_eq!(turn(&rows), ran);
    rows.push(old(prompt("b")));
    assert_eq!(turn(&rows), chat);
    // One view follows a session: talk, then work, then talk again.
    let mut view = Reader::new(home.0.clone());
    let mut rows = vec![prompt("a"), end()];
    for (more, now_is) in [
        (vec![], chat),
        (vec![prompt("b"), tool("Bash")], ran),
        (vec![answer("b"), end()], ran),
        (vec![prompt("c"), end()], chat),
    ] {
        rows.extend(more);
        home.transcript(&rows);
        let live = Process {
            start: START,
            began: None,
        };
        let seen = view.read(&BTreeMap::from([(41, live)]), now());
        assert_eq!(seen[0].turn, now_is, "{} rows", rows.len());
    }
    // No readable log: nothing is said.
    fs::remove_file(home.project().join(format!("{SESSION}.jsonl"))).unwrap();
    let live = Process {
        start: START,
        began: None,
    };
    let rows = Reader::new(home.0.clone()).read(&BTreeMap::from([(41, live)]), now());
    assert_eq!(rows[0].turn, None);
}

/// What a session writes to its subagent while that works.
fn told(kind: &str, content: Value) -> Value {
    json!({"type": "user", "timestamp": "2026-12-20T10:07:00Z", "isMeta": true,
        "message": {"role": "user", "content": content}, "origin": {"kind": kind}})
}

#[test]
fn a_subagent_has_the_task_its_session_gave_it_last() {
    let read = |sent: &[Value]| {
        let home = Home::new();
        let rows = [&working()[..], sent].concat();
        home.agent("one", open("Coder: T77001 parser"), &rows);
        let rows = home.read();
        assert!(!format!("{rows:?}").contains("SECRET"));
        let a = &rows[0].agents[0];
        (a.task.clone(), a.others.clone())
    };
    let (none, one) = (None, |id: &str| Some(id.to_owned()));
    assert_eq!(read(&[]), (none.clone(), vec![]));
    let next = "SECRET: T77001 is merged.\nNext task for you: T77002, SECRET.\nAfter it T77003.";
    let given = told("coordinator", json!(next));
    assert_eq!(read(std::slice::from_ref(&given)), (one("T77002"), vec![]));
    let twice = told(
        "coordinator",
        json!("Next task T77008. No, SECRET: new task T77009"),
    );
    assert_eq!(read(&[twice]).0, one("T77009"));
    let parts = json!([{"type": "text", "text": "SECRET. New task T77004"}]);
    let later = told("coordinator", parts);
    assert_eq!(read(&[given.clone(), later]), (one("T77004"), vec![]));
    // A task that is only mentioned is not taken for its own.
    let about = told(
        "coordinator",
        json!("T77005 has landed, SECRET. What is next?"),
    );
    assert_eq!(
        read(std::slice::from_ref(&about)),
        (none.clone(), vec!["T77005".into()])
    );
    let again = told(
        "coordinator",
        json!("Go on with T77001; T77007 waits. SECRET"),
    );
    let both = vec!["T77001".into(), "T77007".into()];
    let thanks = told("coordinator", json!("Thanks. SECRET"));
    assert_eq!(read(&[about, again, thanks]), (none.clone(), both));
    let far = told("coordinator", json!("Your next task\nSECRET, see T77006"));
    assert_eq!(read(&[far]).0, none);
    // Only its session's own messages count, not a notice or its prompt.
    let notice = told("task-notification", json!(next));
    assert_eq!(read(&[notice]), (none, vec![]));
}
