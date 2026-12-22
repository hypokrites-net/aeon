// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use serde_json::{Value, json};
use std::time::Duration;

struct Home(PathBuf);
impl Home {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("aeon-grok-bot-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn path(&self, key: &str) -> PathBuf {
        self.0.join(format!("{}.blob", encode(key)))
    }
    /// Write one key of an account, last changed `ago` seconds before now.
    fn put(&self, account: &str, slice: &str, value: Value, ago: u64) {
        let path = self.path(&format!("sand.client.slice.account.{account}.{slice}"));
        let version = if slice.starts_with("roster") { 4 } else { 1 };
        let raw = json!({"schemaVersion": version, "value": value}).to_string();
        self.raw(&path, &raw, ago);
    }
    fn raw(&self, path: &Path, raw: &str, ago: u64) {
        fs::write(path, raw).unwrap();
        let at = clock() - Duration::from_secs(ago);
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(at).unwrap();
    }
    fn chat(&self, id: &str, entries: Value, ago: u64) {
        let value = json!({"entries": entries, "cloudAgentPeerIds": ["cloud-1"],
            "epochHint": "e", "acceptedSequenceHint": 3, "persistedAt": 1});
        self.put("acct", &format!("transcript.replicas.{id}"), value, ago);
    }
    fn select(&self, id: &str) {
        self.put("acct", "selection.last-agent", json!({"agentId": id}), 50);
    }
    fn reader(&self) -> Reader {
        Reader {
            dir: self.0.clone(),
            seen: HashMap::new(),
        }
    }
    fn read(&self) -> Vec<Chat> {
        let rows = self.reader().read(None, clock().into());
        let text = format!("{rows:?}");
        assert!(!text.contains("SECRET") && !text.contains("acct"), "{text}");
        rows
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A fixed whole second, as every file system keeps it.
fn clock() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_797_000_000)
}

fn encode(key: &str) -> String {
    let (mut bits, mut n, mut out) = (0u32, 0, String::new());
    for b in key.bytes() {
        bits = bits << 8 | u32::from(b);
        n += 8;
        while n >= 5 {
            n -= 5;
            out.push(b"abcdefghijklmnopqrstuvwxyz234567"[(bits >> n & 31) as usize].into());
        }
    }
    if n > 0 {
        out.push(b"abcdefghijklmnopqrstuvwxyz234567"[(bits << (5 - n) & 31) as usize].into());
    }
    out
}

fn person() -> Value {
    json!({"kind": "message", "id": "1", "role": "user", "content": "SECRET", "richText": "SECRET",
        "isStreaming": false, "timestampMs": 1, "seq": 1})
}
fn says(kind: &str) -> Value {
    json!({"kind": "send-message", "id": "2", "message": {"type": kind, "content": "SECRET"},
        "timestampMs": 2, "seq": 2})
}

#[test]
fn file_names_are_keys_in_base32() {
    assert_eq!(decode("mzxw6ytboi").as_deref(), Some("foobar"));
    let key = "sand.client.slice.account.a-1.selection.last-agent";
    assert_eq!(decode(&encode(key)).as_deref(), Some(key));
    for bad in ["MZXW6", "mzxw1", "a=", "77777777"] {
        assert_eq!(decode(bad), None, "{bad}");
    }
}

#[test]
fn open_conversations_have_a_name_and_the_time_of_their_change() {
    let home = Home::new("open");
    let rows = json!({"rows": [
        {"id": "c1", "title": "Ideas for a name", "name": "Bot", "lastEntry": {"text": "SECRET"}},
        {"id": "c2", "title": "", "name": "Helper", "isGroup": false},
        {"id": "c4", "title": null, "name": " "}]});
    home.put("acct", "roster.last-roster", rows, 40);
    home.select("c1");
    home.chat("c1", json!([person()]), 9000);
    home.chat("c2", json!([person()]), 30);
    home.chat("c3", json!([person()]), 9000);
    home.chat("c4", json!([person()]), 100);
    let got = home.read();
    let named: Vec<_> = got
        .iter()
        .map(|c| (c.id.as_str(), c.name.as_deref()))
        .collect();
    // The selected one at any age, the others while they are recent.
    let want = [
        ("c1", Some("Ideas for a name")),
        ("c2", Some("Helper")),
        ("c4", None),
    ];
    assert_eq!(named, want);
    assert_eq!(got[1].wrote, Time::from(clock() - Duration::from_secs(30)));
    // Before the app started nothing but the selection counts.
    let began = Time::from(clock() - Duration::from_secs(60));
    let since = home.reader().read(Some(began), clock().into());
    let ids: Vec<_> = since.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["c1", "c2"]);
    // An account used earlier leaves its files behind.
    home.put("old", "selection.last-agent", json!({"agentId": "o"}), 45);
    let entries = json!({"entries": [person()]});
    home.put("old", "transcript.replicas.o", entries, 45);
    assert_eq!(home.read().len(), 3);
}

#[test]
fn a_turn_shows_work_or_leaves_the_kind_open() {
    let home = Home::new("turn");
    home.select("c1");
    let turn = |entries: Value| {
        home.chat("c1", entries, 5);
        home.read()[0].turn
    };
    let tool = json!({"kind": "tool-call", "id": "3", "name": "SECRET", "status": "done"});
    let launched = json!({"kind": "event", "id": "4",
        "event": {"type": "cloud-agent-launched", "title": "SECRET"}});
    let from = |id: &str| {
        json!({"kind": "message", "id": "5", "role": "user", "content": "SECRET",
            "fromAgent": {"id": id, "name": "SECRET", "kind": "x"}})
    };
    let used = Some(Turn::Work("used a tool"));
    let cloud = Some(Turn::Work("started a cloud agent"));
    let works = Some(Turn::Work("a cloud agent works in it"));
    assert_eq!(turn(json!([person(), tool])), used);
    assert_eq!(turn(json!([person(), tool, says("text")])), used);
    assert_eq!(turn(json!([person(), launched])), cloud);
    assert_eq!(turn(json!([person(), says("cursor-agent")])), cloud);
    assert_eq!(turn(json!([person(), from("cloud-1")])), works);
    // The transcript leaves entries out: showing no work proves nothing.
    assert_eq!(turn(json!([person(), says("text")])), None);
    assert_eq!(turn(json!([person(), from("another-bot")])), None);
    let mcp = json!({"kind": "event", "id": "6", "event": {"type": "mcp-call"}});
    assert_eq!(turn(json!([person(), mcp])), None);
    // The next turn is judged on its own.
    assert_eq!(turn(json!([person(), tool, person(), says("text")])), None);
    assert_eq!(turn(json!([])), None);
}

#[test]
fn an_unknown_format_gives_no_conversation() {
    let home = Home::new("format");
    home.select("c1");
    home.chat("c1", json!([person()]), 5);
    assert_eq!(home.read().len(), 1);
    let key = "sand.client.slice.account.acct.transcript.replicas.c1";
    let path = home.path(key);
    let valid = r#"{"schemaVersion":1,"value":{"entries":[]}}"#;
    let large = valid.to_owned() + &" ".repeat(MAX as usize);
    for raw in [
        "",
        "{",
        "[]",
        "null",
        r#"{"schemaVersion":2,"value":{"entries":[]}}"#,
        r#"{"schemaVersion":1,"value":{"entries":{}}}"#,
        r#"{"schemaVersion":1,"value":{"rows":[]}}"#,
        r#"{"schemaVersion":1,"value":{"entries":[{"kind":7}]}}"#,
        r#"{"value":{"entries":[]}}"#,
        &large,
    ] {
        home.raw(&path, raw, 5);
        assert!(home.read().is_empty(), "{:.60}", raw);
    }
    // A damaged list or selection costs the name or the pick, no more.
    home.chat("c1", json!([person()]), 5);
    for slice in ["roster.last-roster", "selection.last-agent"] {
        home.put("acct", slice, json!(7), 5);
    }
    assert_eq!(home.read()[0].name, None);
    // Other keys and names are not looked at; a missing folder is empty.
    fs::remove_file(&path).unwrap();
    home.raw(&home.0.join("sand-secrets.json"), "SECRET", 5);
    home.raw(&home.path("sand.client.slice.ui-layout"), "SECRET", 5);
    home.put("acct", "send-journal", json!("SECRET"), 5);
    assert!(home.read().is_empty());
    fs::remove_dir_all(&home.0).unwrap();
    assert!(home.read().is_empty());
}

#[test]
fn an_unchanged_transcript_is_read_once() {
    let home = Home::new("once");
    home.select("c1");
    let mut reader = home.reader();
    let mut turn = || reader.read(None, clock().into())[0].turn;
    let tool = json!({"kind": "tool-call", "id": "3", "name": "x"});
    home.chat("c1", json!([person(), tool]), 5);
    assert!(turn().is_some());
    // Same size and time, other content: still the first answer.
    let path = home.path("sand.client.slice.account.acct.transcript.replicas.c1");
    let raw = fs::read_to_string(&path).unwrap();
    home.raw(&path, &raw.replace("tool-call", "tool-none"), 5);
    assert!(turn().is_some());
    home.raw(&path, &raw.replace("tool-call", "tool-none"), 4);
    assert_eq!(turn(), None);
}
