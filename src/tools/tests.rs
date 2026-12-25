// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use crate::chain::Log;
use crate::discover::look_up;
use std::fs;

/// What the tools say to made-up questions, by program and words.
#[derive(Default)]
struct Says(BTreeMap<String, String>);

impl Runner for Says {
    fn output(&mut self, program: &Path, args: &[&str], _: Duration) -> Option<String> {
        let stem = program.file_stem()?.to_str()?;
        self.0.get(&format!("{stem} {}", args.join(" "))).cloned()
    }
}

impl Says {
    fn to(mut self, question: &str, answer: impl Into<String>) -> Self {
        self.0.insert(question.into(), answer.into());
        self
    }

    fn both(claude: &str) -> Self {
        Self::default()
            .to("claude --version", "2.1.286 (Claude Code)")
            .to("codex --version", "codex-cli 0.98.0")
            .to("claude auth status --json", claude)
            .to("codex login status", "Logged in using ChatGPT")
    }
}

fn claude(id: &str) -> String {
    json!({"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty",
        "email": "zoey.private@example.com", "orgId": id, "orgName": "Zoey Private",
        "subscriptionType": "max", "accessToken": "sk-ant-oat01-abcdefghijklmnopqrstuvwx",
        "cookie": "sessionKey=c00kie-of-zoey", "file": "/home/zoey/.claude/.credentials.json"})
    .to_string()
}

const ID: &str = "0b1f2c3d-1111-2222-3333-444455556666";
const OTHER: &str = "0b1f2c3d-1111-2222-3333-444455557777";
/// What the answers have in them and nothing may repeat.
const PRIVATE: &[&str] = &[
    "example.com",
    "private",
    "zoey",
    "sk-ant",
    "sk-proj",
    "c00kie",
    "credentials",
    "0b1f2c3d",
    "444455",
];

/// A state dir whose marks are made, and a folder with two tools.
struct Desk {
    root: crate::scratch::Scratch,
    bin: crate::scratch::Scratch,
    minute: u32,
}

impl Desk {
    fn new(name: &str) -> Self {
        let root = crate::scratch::test_dir(&format!("tools-{name}"));
        fs::write(root.join("account-salt"), "1".repeat(64)).unwrap();
        let bin = crate::scratch::test_dir(&format!("tools-{name}-bin"));
        for tool in ["claude", "codex"] {
            fs::write(bin.join(Self::program(tool)), "").unwrap();
        }
        Self {
            root,
            bin,
            minute: 0,
        }
    }

    fn program(tool: &str) -> String {
        format!("{tool}{}", std::env::consts::EXE_SUFFIX)
    }

    /// Look for tools, a minute after the last time.
    fn scan(&mut self, mut says: Says) {
        self.minute += 1;
        let at = self.at();
        look_up(&self.root, std::slice::from_ref(&*self.bin), &mut says, &at).unwrap();
    }

    fn at(&self) -> String {
        format!("2026-12-24T10:{:02}:00Z", self.minute)
    }

    fn me(&self) -> String {
        me(&self.root).unwrap()
    }

    fn records(&self) -> Vec<Value> {
        let text = fs::read_to_string(crate::store::records_file(&self.root)).unwrap_or_default();
        let lines = text
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap());
        lines
            .filter(|r| r["event"] != crate::chain::EVENT)
            .collect()
    }

    /// The tool and what changed, of the records from `from` on.
    fn changes(&self, from: usize) -> Vec<(String, Vec<String>)> {
        let tools = self.records().into_iter().skip(from);
        tools
            .filter(|r| r["event"] == EVENT)
            .map(|r| {
                let words = r["change"].as_array().unwrap().iter();
                let words = words.map(|w| w.as_str().unwrap().to_owned()).collect();
                (r["tool"].as_str().unwrap().to_owned(), words)
            })
            .collect()
    }

    fn say(&self, words: &str) -> Result<String, String> {
        let words = words.split_whitespace().map(OsString::from);
        let words = words.chain(["--root".into(), self.root.as_os_str().into()]);
        // Whoever runs the tests may do so inside a run.
        answer(words.collect(), |_| false)
    }

    fn json(&self) -> Vec<Value> {
        let doc: Value = serde_json::from_str(&self.say("--json").unwrap()).unwrap();
        doc["tools"].as_array().unwrap().clone()
    }

    fn write(&self, event: Value) -> Value {
        let Value::Object(event) = event else {
            unreachable!()
        };
        crate::store::record::append(&self.root, event).unwrap();
        self.records().pop().unwrap()
    }
}

fn change(tool: &str, words: &[&str]) -> (String, Vec<String>) {
    (tool.into(), words.iter().map(|w| (*w).into()).collect())
}

/// All that stands in the files below `dir`.
fn all(dir: &Path) -> String {
    let mut out = String::new();
    for entry in fs::read_dir(dir).unwrap().flatten() {
        match entry.file_type().unwrap().is_dir() {
            true => out += &all(&entry.path()),
            false => out += &String::from_utf8_lossy(&fs::read(entry.path()).unwrap()),
        }
    }
    out
}

#[test]
fn nothing_private_that_a_tool_says_is_kept_or_shown() {
    let mut desk = Desk::new("private");
    let key = "Logged in using an API key - sk-proj-abcdefghijklmnopqrstuvwx0123";
    let says = |claude: &str| {
        Says::both(claude).to("codex login status", key).to(
            "codex --version",
            "zoey.private@example.com 0b1f2c3d.1 sk-proj-1.2 0.98.0",
        )
    };
    let mut shown = String::new();
    // A good answer, one of another form, and an error that names somebody.
    for answer in [
        claude(ID),
        "error: zoey.private@example.com has no /home/zoey/.claude/.credentials.json".into(),
        claude(OTHER),
        r#"{"loggedIn": "zoey.private@example.com", "orgId": {"id": "0b1f2c3d"}}"#.into(),
    ] {
        desk.scan(says(&answer));
        for words in ["", "--json", "name claude zoey.private@example.com"] {
            let (Ok(said) | Err(said)) = desk.say(words);
            shown += &said;
        }
    }
    let changes = desk.changes(0);
    assert_eq!(
        changes,
        [
            change("claude", &["first seen"]),
            change("codex", &["first seen"]),
            change("claude", &["account"])
        ]
    );
    // The paths of the programs are in installed.json, as ever.
    let kept = all(&desk.root).replace(&*desk.bin.to_string_lossy().replace('\\', "\\\\"), "");
    for private in PRIVATE {
        for (what, text) in [("kept", &kept), ("shown", &shown)] {
            let text = text.to_ascii_lowercase();
            assert!(!text.contains(private), "{private} is {what}: {text}");
        }
    }
    assert!(shown.contains("0.98.0") && shown.contains(" p-"), "{shown}");
}

#[test]
fn a_record_is_written_when_something_is_other_than_it_was_and_only_then() {
    let mut desk = Desk::new("changes");
    desk.scan(Says::both(&claude(ID)));
    let first = desk.records();
    assert_eq!(first.len(), 2);
    let (tool, mark) = (&first[0], first[0][MARK].as_str().unwrap().to_owned());
    assert!(marks::is(marks::Of::Provider, &mark));
    let want = json!({"tool": "claude", "provider": "anthropic", "version": "2.1.286",
        "signed_in": "yes", "ts": "2026-12-24T10:01:00Z", OS: desk.me(), MARK: mark});
    for (key, value) in want.as_object().unwrap() {
        assert_eq!(&tool[key], value, "{key}");
    }
    assert!(tool.get(ACCOUNT).is_none());
    assert_eq!(first[1]["signed_in"], "yes");
    assert!(first[1].get(MARK).is_none());

    let mut from = 2;
    let mut then = |says: Says, want: &[(String, Vec<String>)]| {
        desk.scan(says);
        assert_eq!(desk.changes(from), want);
        from += want.len();
    };
    let same = || Says::both(&claude(ID));
    then(same(), &[]);
    // A tool that does not answer this time is what it was.
    then(Says::default(), &[]);
    let newer = same().to("claude --version", "2.1.287");
    then(newer, &[change("claude", &["version"])]);
    let out = Says::both(r#"{"loggedIn": false}"#).to("codex login status", "Not logged in");
    let words = ["version", "sign-in", "account"];
    then(
        out,
        &[change("claude", &words), change("codex", &["sign-in"])],
    );
    then(
        same(),
        &[change("claude", &words[1..]), change("codex", &["sign-in"])],
    );
    then(
        Says::both(&claude(OTHER)),
        &[change("claude", &["account"])],
    );
    let last = desk.records().pop().unwrap();
    assert_ne!(last[MARK], mark.as_str());

    // Gone, and back. A record of that is written once each.
    let codex = desk.bin.join(Desk::program("codex"));
    fs::remove_file(&codex).unwrap();
    for _ in 0..2 {
        desk.scan(Says::both(&claude(OTHER)));
    }
    assert_eq!(desk.changes(from), [change("codex", &["gone"])]);
    // Nor again when the list does not say what was recorded.
    let list = crate::discover::installed_file(&desk.root);
    let mut rows: Value = serde_json::from_str(&fs::read_to_string(&list).unwrap()).unwrap();
    for row in rows.as_array_mut().unwrap() {
        row.as_object_mut().unwrap().remove("recorded").unwrap();
    }
    fs::write(&list, rows.to_string()).unwrap();
    crate::discover::settle(&desk.root).unwrap();
    assert_eq!(desk.changes(from).len(), 1);
    let gone = desk.records().pop().unwrap();
    assert_eq!(gone["gone"], true);
    assert!(gone.get("version").is_none());
    assert_eq!(desk.json().len(), 1);
    fs::write(&codex, "").unwrap();
    for _ in 0..2 {
        desk.scan(Says::both(&claude(OTHER)));
    }
    assert_eq!(desk.changes(from + 1), [change("codex", &["back"])]);
    // With the account it had: that is as old as before.
    let rows = desk.json();
    let codex = rows.iter().find(|r| r["tool"] == "codex").unwrap();
    assert_eq!(codex["first_seen"], "2026-12-24T10:01:00Z");
    assert_eq!(codex["since"], "2026-12-24T10:06:00Z");
}

/// The file with what was found is only a help: without it the ledger says
/// what is known.
#[test]
fn the_ledger_is_asked_when_the_list_of_tools_is_lost() {
    let mut desk = Desk::new("lost");
    desk.scan(Says::both(&claude(ID)));
    fs::remove_file(crate::discover::installed_file(&desk.root)).unwrap();
    desk.scan(Says::both(&claude(ID)));
    assert_eq!(desk.records().len(), 2);
}

#[test]
fn the_list_says_since_when_an_account_is_used() {
    let mut desk = Desk::new("since");
    assert!(desk.say("").unwrap().contains("aeon scan"));
    let since = |desk: &Desk| {
        let rows = desk.json();
        let row = rows.iter().find(|r| r["tool"] == "claude").unwrap();
        let time = |key: &str| row[key].as_str().unwrap()[11..16].to_owned();
        (time("first_seen"), time("since"))
    };
    let times = |a: &str, b: &str| (a.to_owned(), b.to_owned());
    // Asked for the first time it says less than later: no other account.
    let old = Says::both(&claude(ID)).to("claude --version", "2.1.9");
    desk.scan(old);
    desk.scan(Says::both(&claude(ID)));
    assert_eq!(since(&desk), times("10:01", "10:01"));
    let mark = desk.records().pop().unwrap()[MARK].clone();
    for name in ["team", "crew"] {
        let (me, mark) = (desk.me(), mark.as_str());
        names::set(&desk.root, "claude", &me, mark, Some(name)).unwrap();
        desk.scan(Says::both(&claude(ID)));
        assert_eq!(desk.records().pop().unwrap()[ACCOUNT], name);
        assert_eq!(since(&desk), times("10:01", "10:01"));
    }
    desk.scan(Says::both(&claude(OTHER)));
    assert_eq!(since(&desk), times("10:01", "10:05"));
    desk.scan(Says::both(r#"{"loggedIn": false}"#));
    assert_eq!(since(&desk), times("10:01", "10:06"));
    let text = desk.say("").unwrap();
    let line = text.lines().find(|l| l.starts_with("claude")).unwrap();
    let cells: Vec<_> = line
        .split("  ")
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .collect();
    let me = format!("{} (this)", desk.me());
    assert_eq!(
        cells,
        ["claude", "2.1.286", &me, "-", "no", "2026-12-24 10:06 UTC"]
    );
}

#[test]
fn a_nickname_goes_with_the_account_and_not_with_the_tool() {
    let mut desk = Desk::new("nickname");
    // Before the tool was found: the name waits for the account.
    let said = desk.say("name claude team-main").unwrap();
    assert!(said.contains("aeon scan did not find claude"), "{said}");
    assert!(desk.records().is_empty());
    desk.scan(Says::both(&claude(ID)));
    let account = |desk: &Desk, tool: &str| {
        let rows = desk.json();
        rows.iter().find(|r| r["tool"] == tool).unwrap()[ACCOUNT].clone()
    };
    assert_eq!(account(&desk, "claude"), "team-main");
    desk.scan(Says::both(&claude(OTHER)));
    assert_eq!(account(&desk, "claude"), Value::Null);
    desk.scan(Says::both(&claude(ID)));
    assert_eq!(account(&desk, "claude"), "team-main");
    let from = desk.records().len();
    // Codex states no account: its name is that of the tool here.
    desk.say("name codex plus").unwrap();
    assert_eq!(account(&desk, "codex"), "plus");
    desk.say("name codex plus").unwrap();
    desk.say("name codex --clear").unwrap();
    assert_eq!(account(&desk, "codex"), Value::Null);
    let nickname = || change("codex", &["nickname"]);
    assert_eq!(desk.changes(from), [nickname(), nickname()]);

    let known = desk.records().len();
    for wrong in [
        "zoey.private@example.com",
        "0b1f2c3d-1111-2222-3333-444455556666",
        "1234",
        "p-0a1b2c",
        "a-0a1b2c",
        "org-123456",
        "sk-ant-oat01-abcdefghijkl",
        "x/y",
        "-x",
        "a-name-that-is-longer-than-it-may",
    ] {
        let error = desk.say(&format!("name claude {wrong}")).unwrap_err();
        assert!(!error.contains(wrong), "{error}");
    }
    // Also the ID itself where it is short enough to pass for a word.
    desk.scan(Says::both(&claude("zoey-7")));
    let error = desk.say("name claude Zoey-7").unwrap_err();
    assert!(error.contains("ID of the account"), "{error}");
    let error = desk.say("name zoey.private@example.com team").unwrap_err();
    assert!(
        error.contains("one of claude") && !error.contains("zoey"),
        "{error}"
    );
    for wrong in [
        "name",
        "name claude",
        "name claude x --clear",
        "list",
        "--clear",
        "pair",
    ] {
        assert_eq!(desk.say(wrong).unwrap_err(), WRONG_WORDS, "{wrong}");
    }
    assert_eq!(
        desk.changes(known),
        [change("claude", &["account", "nickname"])]
    );
}

/// A second system account with the same state dir, as the WSL and Windows
/// have it.
fn second(desk: &Desk) -> String {
    let other = "a-0a1b2c".to_owned();
    assert_ne!(other, desk.me());
    let record = json!({"event": EVENT, "ts": "2026-12-24T09:00:00Z", "tool": "claude",
        "provider": "anthropic", "version": "2.1.280", "signed_in": "yes", OS: other,
        MARK: "p-123456", "change": ["first seen"]});
    let mut records =
        fs::read_to_string(crate::store::records_file(&desk.root)).unwrap_or_default();
    records += &format!("{record}\n");
    let file = crate::store::records_file(&desk.root);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, records).unwrap();
    other
}

#[test]
fn two_system_accounts_are_two_until_the_owner_pairs_them() {
    let mut desk = Desk::new("pair");
    let other = second(&desk);
    desk.scan(Says::both(&claude(ID)));
    // What the other account has is not gone because this one looked.
    assert_eq!(desk.json().len(), 3);
    let paired = |desk: &Desk| {
        let rows = desk.json();
        let row = rows.iter().find(|r| r[OS] == other.as_str()).unwrap();
        assert_eq!(row["this_account"], false);
        row["one_with_this"] == true
    };
    assert!(!paired(&desk));
    let unknown = desk.say("pair a-ffffff").unwrap_err();
    assert!(
        unknown.contains("no record speaks of a-ffffff"),
        "{unknown}"
    );
    let wrong = desk.say("pair zoey.private@example.com").unwrap_err();
    assert!(!wrong.contains("zoey"), "{wrong}");
    assert!(desk.say(&format!("pair {}", desk.me())).is_err());

    desk.say(&format!("pair {other}")).unwrap();
    assert!(paired(&desk) && desk.say("").unwrap().contains("a-0a1b2c (paired)"));
    let called = Called::read(&desk.root, &[]);
    let [one, two] = [json!(desk.me()), json!(other)].map(|a| called.system([&a]).unwrap());
    assert_eq!(one, two);
    desk.say(&format!("unpair {other}")).unwrap();
    assert!(!paired(&desk));
    let called = Called::read(&desk.root, &[]);
    assert_eq!(called.system([&json!(other)]).unwrap(), other);
}

#[test]
fn runs_readings_and_targets_say_under_which_accounts_they_were_made() {
    let mut desk = Desk::new("stamp");
    desk.scan(Says::both(&claude(ID)));
    desk.say("name codex plus").unwrap();
    let me = desk.me();
    let mark = desk.records()[0][MARK].clone();
    let at = "2026-12-24T12:00:00Z";
    let start = |agent: &str| json!({"event": "start", "ts": at, "agent": agent, "task_id": "T1", "run_id": agent});
    let run = desk.write(start("Claude"));
    assert_eq!((&run[OS], &run[ACCOUNT]), (&json!(me), &mark));
    let probe = json!({"event": "probe", "ts": at, "agent": "Codex", "window": "weekly",
        "used_pct": 3, "resets_at": "2026-12-30T00:00:00Z", "source": "x"});
    let reading = desk.write(probe);
    assert_eq!(
        (&reading[OS], &reading[ACCOUNT]),
        (&json!(me), &json!("plus"))
    );
    // No tool of its own was found, and nobody gave the account a name.
    let run = desk.write(start("Grok"));
    assert_eq!((&run[OS], run.get(ACCOUNT)), (&json!(me), None));
    // The money account of agents on OpenRouter has no tool at all.
    desk.say("name openrouter credits").unwrap();
    let run = desk.write(start("GLM-OR"));
    assert_eq!(run[ACCOUNT], "credits");
    // What says so itself is believed, in the form that names nobody.
    let mut own = start("Claude");
    own[OS] = "a-0a1b2c".into();
    assert_eq!(desk.write(own.clone())[OS], "a-0a1b2c");
    own[OS] = "zoey".into();
    let refused = crate::store::record::append(&desk.root, own.as_object().unwrap().clone());
    assert!(!refused.unwrap_err().to_string().contains("zoey"));
    let mut own = start("Claude");
    own[ACCOUNT] = "zoey.private@example.com".into();
    let refused = crate::store::record::append(&desk.root, own.as_object().unwrap().clone());
    assert!(!refused.unwrap_err().to_string().contains("zoey"));
    // Other kinds carry none.
    let note = json!({"event": "flag", "ts": at, "task_id": "T1", "text": "x"});
    assert!(desk.write(note).get(OS).is_none());

    let log = |event: Value| {
        crate::chain::append_value(&desk.root, Log::Events, &event).unwrap();
        let text = fs::read_to_string(crate::ledger::own::log(&desk.root)).unwrap();
        serde_json::from_str::<Value>(text.lines().last().unwrap()).unwrap()
    };
    let event = |kind: &str| {
        json!({"specversion": "1.0", "id": "1", "source": "/aeon", "type": kind, "time": at,
            "lmagent": "Codex", "lmrun": "r1", "lmtask": "T1", "data": {}})
    };
    let status = log(event(crate::protocol::a2a::STATUS_TYPE));
    assert_eq!(
        (&status[LOG_OS], &status[LOG_ACCOUNT]),
        (&json!(me), &json!("plus"))
    );
    let other = log(event("dev.aeon.other"));
    assert!(other.get(LOG_OS).is_none());
    let mut signed = event(crate::protocol::a2a::STATUS_TYPE);
    signed["sig"] = "x".into();
    assert!(log(signed).get(LOG_OS).is_none());
}

/// What the event log says about a run is what the reports and the command
/// that explains it read.
#[test]
fn a_run_in_the_event_log_keeps_its_accounts_in_every_reader() {
    let mut desk = Desk::new("log");
    desk.scan(Says::both(&claude(ID)));
    desk.say("name codex plus").unwrap();
    for (n, state) in ["TASK_STATE_WORKING", "TASK_STATE_COMPLETED"]
        .iter()
        .enumerate()
    {
        let at = format!("2026-12-24T12:0{n}:00Z");
        let event = json!({"specversion": "1.0", "id": format!("r1-{n}"), "source": "/aeon/run/r1",
            "type": crate::protocol::a2a::STATUS_TYPE, "time": at, "lmagent": "Codex",
            "lmrun": "r1", "lmtask": "T1", "data": {"taskId": "r1", "contextId": "T1",
            "status": {"state": state, "timestamp": at}}});
        crate::chain::append_value(&desk.root, Log::Events, &event).unwrap();
    }
    let me = desk.me();
    let records = crate::report::records::read_records(&desk.root)
        .unwrap()
        .unwrap();
    let run = records.iter().filter(|r| r["run_id"] == "r1");
    let mut kinds = Vec::new();
    for record in run {
        kinds.push(record["event"].as_str().unwrap().to_owned());
        assert_eq!(
            (&record[OS], &record[ACCOUNT]),
            (&json!(me), &json!("plus")),
            "{record}"
        );
    }
    assert!(
        ["start", "end"]
            .iter()
            .all(|k| kinds.iter().any(|kind| kind == k)),
        "{kinds:?}"
    );
    let doc = crate::run::explain::explain(&desk.root, "r1").unwrap();
    assert_eq!(
        (&doc["happened"][OS], &doc["happened"][ACCOUNT]),
        (&json!(me), &json!("plus"))
    );
    let text = crate::run::explain::text(&doc);
    assert!(
        text.contains("provider account: plus") && text.contains(&me),
        "{text}"
    );
}

/// Each kind that says who used an account, and none that a person signed.
#[test]
fn every_run_reading_and_target_is_marked() {
    let desk = Desk::new("kinds");
    let marked = |event: Value| {
        let mut event = event.as_object().unwrap().clone();
        stamp(&desk.root, &mut event);
        event.contains_key(OS)
    };
    let quota = [crate::ledger::quota::EVENT, crate::ledger::quota::ERROR];
    let runs = ["start", "end", "task-start", "task-end", "probe", "balance"];
    for kind in runs.into_iter().chain(quota).chain([crate::target::EVENT]) {
        assert!(marked(json!({"event": kind, "agent": "Codex"})), "{kind}");
        assert!(
            !marked(json!({"event": kind, "agent": "Codex", "sig": "x"})),
            "{kind}"
        );
    }
    for kind in ["verdict", "outcome", "note", EVENT, crate::host::EVENT] {
        assert!(!marked(json!({"event": kind, "agent": "Codex"})), "{kind}");
    }
}

/// The reports count runs: a tool is none.
#[test]
fn a_tool_is_nothing_that_a_report_counts() {
    let rows = vec![json!({"event": EVENT, "tool": "claude", OS: "a-0a1b2c"})];
    let kept = crate::strike::Strikes::from_events(&rows).keep(rows);
    assert_eq!(kept, Vec::<Value>::new());
}

/// What another program wrote into the files of the state dir goes no further.
#[test]
fn a_foreign_value_reaches_no_record() {
    let mut desk = Desk::new("foreign-files");
    desk.scan(Says::both(&claude(ID)));
    let file = crate::discover::installed_file(&desk.root);
    let text = fs::read_to_string(&file).unwrap();
    let mark = desk.records()[0][MARK].as_str().unwrap().to_owned();
    let text = text
        .replace(&mark, "zoey.private@example.com")
        .replace("2.1.286", "2.zoey@example.com")
        .replace("0.98.0", "0.99.0")
        .replace("\"openai\"", "\"zoey.private\"");
    // Nor does it say what the ledger was told.
    let mut rows: Value = serde_json::from_str(&text).unwrap();
    for row in rows.as_array_mut().unwrap() {
        row.as_object_mut().unwrap().remove("recorded").unwrap();
    }
    fs::write(&file, rows.to_string()).unwrap();
    let start = json!({"event": "start", "ts": "2026-12-24T12:00:00Z", "agent": "Claude",
        "task_id": "T1", "run_id": "r1"});
    desk.write(start);
    crate::discover::settle(&desk.root).unwrap();
    let line = json!({"specversion": "1.0", "id": "1", "source": "/aeon/run/r2", "lmrun": "r2",
        "type": crate::protocol::a2a::STATUS_TYPE, "time": "2026-12-24T12:00:00Z", "lmtask": "T1",
        "lmagent": "Codex", LOG_OS: "zoey", LOG_ACCOUNT: "zoey@example.com", "data": {"taskId": "r2",
        "status": {"state": "TASK_STATE_WORKING", "timestamp": "2026-12-24T12:00:00Z"}}});
    fs::write(crate::ledger::own::log(&desk.root), format!("{line}\n")).unwrap();
    let mut shown: String = desk.records().iter().map(Value::to_string).collect();
    let known = crate::report::records::read_records(&desk.root).unwrap();
    assert!(known.iter().flatten().any(|r| r["run_id"] == "r2"));
    shown.extend(known.iter().flatten().map(Value::to_string));
    shown += &crate::run::explain::explain(&desk.root, "r2")
        .unwrap()
        .to_string();
    assert!(!shown.contains("zoey"), "{shown}");

    let file = crate::store::records_file(&desk.root);
    let mut records = fs::read_to_string(&file).unwrap();
    let run = json!({"event": "end", "ts": "2026-12-24T12:00:00Z", "agent": "Codex", "run_id": "r3",
        "exit": 0, OS: "zoey", ACCOUNT: "zoey@example.com"});
    records += &format!("{run}\n");
    fs::write(&file, records).unwrap();
    let doc = crate::run::explain::explain(&desk.root, "r3").unwrap();
    assert!(!doc.to_string().contains("zoey"), "{doc}");
}

/// A folder of the system has the name of its user in it.
#[test]
fn an_error_does_not_say_in_which_folder() {
    let mut desk = Desk::new("error");
    let config = crate::store::config(&desk.root, "accounts.json");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    // A folder in the place of the file, and then in that of its lock.
    fs::create_dir(&config).unwrap();
    let mut errors = vec![desk.say("name codex plus").unwrap_err()];
    fs::remove_dir(&config).unwrap();
    let lock = config.with_extension("json.lock");
    let _ = fs::remove_file(&lock);
    fs::create_dir(&lock).unwrap();
    errors.push(desk.say("name codex plus").unwrap_err());
    fs::remove_dir(&lock).unwrap();
    let held = crate::files::change(&config).unwrap();
    errors.push(desk.say("name codex plus").unwrap_err());
    assert!(
        errors[2].contains("another program changes accounts.json"),
        "{errors:?}"
    );
    drop(held);
    // The name is kept, but the records cannot be read.
    desk.scan(Says::both(&claude(ID)));
    let records = crate::store::ledger_dir(&desk.root);
    fs::remove_dir_all(&records).unwrap();
    fs::write(&records, "").unwrap();
    let error = desk.say("name codex plus").unwrap_err();
    assert!(error.contains("aeon scan does it"), "{error}");
    let folder = desk.root.file_name().unwrap().to_str().unwrap();
    assert!(!error.contains(folder), "{error}");
    for error in errors {
        assert!(
            error.contains("accounts.json") && !error.contains(folder),
            "{error}"
        );
    }
}

#[test]
fn two_accounts_of_one_provider_have_two_nicknames() {
    let mut desk = Desk::new("twice");
    desk.scan(Says::both(&claude(ID)));
    desk.say("name claude main").unwrap();
    // The account of another provider may have the same one.
    desk.say("name codex main").unwrap();
    desk.scan(Says::both(&claude(OTHER)));
    let error = desk.say("name claude main").unwrap_err();
    assert!(error.contains("another account"), "{error}");
    desk.say("name claude second").unwrap();
    // One that waits for its account is not given to a second one either.
    let desk = Desk::new("twice-bind");
    let (one, two) = ("p-111111", "p-222222");
    names::set(&desk.root, "claude", "a-0a1b2c", Some(one), Some("main")).unwrap();
    names::set(&desk.root, "claude", &desk.me(), None, Some("main")).unwrap();
    let waits = Names::load(&desk.root);
    assert_eq!(waits.of("claude", &desk.me(), Some(two)), None);
    names::bind(&desk.root, "claude", &desk.me(), two).unwrap();
    let names = Names::load(&desk.root);
    assert_eq!((names.marked(one), names.marked(two)), (Some("main"), None));
    assert_eq!(names.of("claude", &desk.me(), None), None);
    // At another provider it is another account in any case.
    names::set(
        &desk.root,
        "codex",
        &desk.me(),
        Some("p-333333"),
        Some("main"),
    )
    .unwrap();
}

/// Names that can't be read for a moment were not taken away.
#[test]
fn a_damaged_file_of_names_changes_nothing_in_the_ledger() {
    let mut desk = Desk::new("damaged");
    // No tool here says which account it uses.
    let says = || Says::both(r#"{"loggedIn": true}"#);
    desk.scan(says());
    desk.say("name codex plus").unwrap();
    let known = desk.records().len();
    let config = crate::store::config(&desk.root, "accounts.json");
    let good = fs::read(&config).unwrap();
    fs::write(&config, "{").unwrap();
    let error = crate::discover::settle(&desk.root).unwrap_err().to_string();
    assert!(error.contains("accounts.json is damaged"), "{error}");
    fs::write(&config, good).unwrap();
    desk.scan(says());
    assert_eq!(desk.records().len(), known);
}

/// The chain has the order of the records; a clock may be set back.
#[test]
fn a_clock_that_was_ahead_once_does_not_stay_the_newest() {
    let mut desk = Desk::new("clock");
    desk.scan(Says::both(&claude(ID)));
    desk.minute = 50;
    desk.scan(Says::both(&claude(ID)).to("claude --version", "2.1.287"));
    desk.minute = 10;
    fs::remove_file(crate::discover::installed_file(&desk.root)).unwrap();
    desk.scan(Says::both(&claude(ID)));
    assert_eq!(
        desk.changes(2),
        [
            change("claude", &["version"]),
            change("claude", &["version"])
        ]
    );
    let rows = desk.json();
    assert!(rows.iter().any(|r| r["version"] == "2.1.286"), "{rows:?}");
}

#[test]
fn a_tool_is_written_by_a_scan_only() {
    let desk = Desk::new("event");
    let event = json!({"event": EVENT, "tool": "claude", OS: "a-0a1b2c"}).to_string();
    let refused = crate::store::record::run(&desk.root, &["event".into(), event]);
    assert!(refused.unwrap_err().to_string().contains("use aeon scan"));
    let words = |words: &str| words.split(' ').map(OsString::from).collect();
    for command in [
        "name codex plus",
        "name codex --clear",
        "pair a-0a1b2c",
        "unpair a-0a1b2c",
    ] {
        let refused = answer(words(command), |_| true).unwrap_err();
        assert!(refused.contains("inside a run"), "{refused}");
    }
}

/// Somebody who is signed out uses no account.
#[test]
fn a_tool_that_is_signed_out_uses_no_account() {
    let mut desk = Desk::new("out");
    desk.say("name codex plus").unwrap();
    desk.scan(Says::both(&claude(ID)).to("codex login status", "Not logged in"));
    let tool = desk.records().pop().unwrap();
    assert_eq!(
        (&tool["signed_in"], tool.get(ACCOUNT)),
        (&json!("no"), None)
    );
    assert_eq!(account_of(&desk.root, &desk.me(), "Codex"), None);
    desk.scan(Says::both(&claude(ID)));
    assert_eq!(
        account_of(&desk.root, &desk.me(), "Codex").as_deref(),
        Some("plus")
    );
}

/// Without its salt nothing is marked: neither a test nor a program that
/// links this library makes one.
#[test]
fn only_the_program_makes_the_salt() {
    let root = crate::scratch::test_dir("tools-salt");
    assert_eq!(me(&root), None);
    let run = json!({"event": "start", "ts": "2026-12-24T12:00:00Z", "agent": "Codex",
        "task_id": "T1", "run_id": "r"});
    let line = crate::store::record::append(&root, run.as_object().unwrap().clone()).unwrap();
    assert!(!line.contains(OS) && !root.join("account-salt").exists());
}

/// Lines that somebody else wrote into the records are not shown.
#[test]
fn only_what_a_record_may_say_is_shown() {
    let desk = Desk::new("foreign");
    second(&desk);
    let file = crate::store::records_file(&desk.root);
    let mut text = fs::read_to_string(&file).unwrap();
    for (key, value) in [
        ("tool", json!("zoey.private@example.com")),
        (OS, json!("zoey")),
        (ACCOUNT, json!("zoey.private@example.com")),
        (MARK, json!(ID)),
        ("version", json!("zoey.private@example.com")),
        ("signed_in", json!("as zoey")),
        ("email", json!("zoey.private@example.com")),
    ] {
        let mut record = json!({"event": EVENT, "ts": "2026-12-24T09:30:00Z", "tool": "claude",
            OS: "a-0a1b2c"});
        record[key] = value;
        text += &format!("{record}\n");
        // While it is the newest.
        fs::write(&file, &text).unwrap();
        let shown = desk.say("").unwrap() + &desk.say("--json").unwrap();
        for private in PRIVATE {
            assert!(
                !shown.to_ascii_lowercase().contains(private),
                "{private}: {shown}"
            );
        }
        assert!(shown.contains("a-0a1b2c"), "{shown}");
    }
}

/// The machine signs what it writes about its tools, once it has a key.
#[test]
fn a_record_of_a_tool_has_the_signature_of_the_machine() {
    let mut desk = Desk::new("signed");
    crate::identity::tests::command(&desk.root, &["create", "Ana", "--kind", "person"]);
    desk.scan(Says::both(&claude(ID)));
    let records = desk.records();
    let tools: Vec<_> = records.iter().filter(|r| r["event"] == EVENT).collect();
    assert_eq!(tools.len(), 2);
    assert!(tools.iter().all(|r| r["lmsig"].is_string()), "{tools:?}");
}

/// A nickname that was changed since is still that account's.
#[test]
fn an_account_is_called_what_it_is_called_now() {
    let mut desk = Desk::new("called");
    desk.scan(Says::both(&claude(ID)));
    desk.say("name claude first").unwrap();
    desk.say("name claude second").unwrap();
    let records = desk.records();
    let called = Called::read(&desk.root, &records);
    let mark = records[0][MARK].clone();
    for was in [json!("first"), json!("second"), mark] {
        assert_eq!(called.account("Claude", [&was]).as_deref(), Some("second"));
    }
    // Another tool's account may have had the same name.
    assert_eq!(
        called.account("Codex", [&json!("first")]).as_deref(),
        Some("first")
    );
    assert_eq!(called.account("Claude", [&json!("zoey@example.com")]), None);
}
