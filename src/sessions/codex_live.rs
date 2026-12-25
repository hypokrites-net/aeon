// SPDX-License-Identifier: BSD-3-Clause
//! Sessions the Codex desktop app's server hosts now. The server is
//! no run; a rollout the app started is one while its turn is open: written
//! after the server started and within the hour, with no end of turn since
//! the last start. A CLI's own rollout is found by its folder and start.
//! Only identity, model, effort and event types are kept.
use super::{
    codex::files,
    turn::{Clock, Kinds, Turn, codex_item},
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

type Time = DateTime<Utc>;
const SILENT_S: i64 = super::claude_live::SILENT_S;
const TAIL: u64 = 1 << 20;
/// The rollout tree is listed at most this often.
const LIST_EVERY: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq)]
pub struct Hosted {
    pub id: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub cwd: Option<String>,
    pub began: Option<Time>,
    pub wrote: Time,
    /// The thread that started this one.
    pub parent: Option<String>,
    /// What its turn did; None when the part read did not say.
    pub turn: Option<Turn>,
    /// Its time in turns; None when the rollout is longer than the part
    /// read, or its records carry no times.
    pub turns: Option<Clock>,
    pub desktop: bool,
    pub running: bool,
    /// Its own log.
    pub log: Option<PathBuf>,
}

/// A Codex CLI whose session is asked for.
#[derive(Clone, Debug)]
pub struct Cli {
    pub pid: u32,
    pub cwd: String,
    pub began: Time,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Record {
    #[serde(rename = "type")]
    kind: Value,
    payload: Payload,
}

/// The time of a record, read only where a turn begins or ends and for the
/// newest one.
fn stamp(line: &[u8]) -> Option<Time> {
    #[derive(Deserialize)]
    struct Timed {
        timestamp: Value,
    }
    let record = serde_json::from_slice::<Timed>(line).ok()?;
    record.timestamp.as_str()?.parse().ok()
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Payload {
    #[serde(rename = "type")]
    kind: Value,
    id: Value,
    originator: Value,
    timestamp: Value,
    cwd: Value,
    model: Value,
    effort: Value,
    parent_thread_id: Value,
    item: Item,
    parsed_cmd: Kinds,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Item {
    #[serde(rename = "type")]
    kind: Value,
    parsed_cmd: Kinds,
}

fn text(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

type Stamp = (SystemTime, u64);

pub struct Reader {
    root: PathBuf,
    listed: Option<Instant>,
    paths: Vec<PathBuf>,
    /// By rollout: its session, or None when it names none.
    seen: HashMap<PathBuf, (Stamp, Option<Hosted>)>,
}

impl Reader {
    pub fn new(home: &Path) -> Self {
        Self {
            root: home.join("sessions"),
            listed: None,
            paths: Vec::new(),
            seen: HashMap::new(),
        }
    }

    /// Open sessions of the app server that began at `server`.
    #[cfg(test)]
    pub fn read(&mut self, server: Option<Time>, now: Time) -> Vec<Hosted> {
        self.sessions(Some(server), &[], now).0
    }

    /// Open sessions of the app server (when one runs, and since when), and
    /// the session of each CLI, by pid.
    pub fn sessions(
        &mut self,
        server: Option<Option<Time>>,
        clis: &[Cli],
        now: Time,
    ) -> (Vec<Hosted>, Vec<(u32, Hosted)>) {
        // The app's sessions are those written within the hour; a CLI may
        // sit at its prompt for longer.
        let hosts = |wrote: Time| {
            (now - wrote).num_seconds() < SILENT_S
                && server.is_some_and(|began| began.is_none_or(|t| wrote >= t))
        };
        let first = clis.iter().map(|c| c.began).min();
        let recent = |p: &Path| -> Option<(Stamp, Time)> {
            let m = p.metadata().ok()?;
            let at = m.modified().ok()?;
            let wrote = Time::from(at);
            (hosts(wrote) || first.is_some_and(|t| wrote >= t)).then_some(((at, m.len()), wrote))
        };
        if self.listed.is_none_or(|t| t.elapsed() >= LIST_EVERY) {
            self.listed = Some(Instant::now());
            self.paths.clear();
            let _ = files(&self.root, 0, &mut self.paths);
            self.paths.retain(|p| recent(p).is_some());
        }
        let mut out = Vec::new();
        let mut seen = HashMap::new();
        for path in &self.paths {
            let Some((stamp, wrote)) = recent(path) else {
                continue;
            };
            let row = match self.seen.remove(path) {
                Some((s, row)) if s == stamp => row,
                _ => open(path, wrote).ok().flatten(),
            };
            out.extend(row.clone());
            seen.insert(path.clone(), (stamp, row));
        }
        self.seen = seen;
        out.sort_by(|a, b| (a.began, &a.id).cmp(&(b.began, &b.id)));
        let (app, own): (Vec<_>, Vec<_>) = out.into_iter().partition(|h| h.desktop);
        let app = app
            .into_iter()
            .filter(|h| h.running && hosts(h.wrote))
            .collect();
        (app, matched(clis, own))
    }
}

/// Each CLI's newest session: begun in its folder after it started. Two
/// CLIs that could both have begun one leave it to neither.
fn matched(clis: &[Cli], sessions: Vec<Hosted>) -> Vec<(u32, Hosted)> {
    let folder = |p: &str| {
        let p = p.replace('\\', "/");
        let p = p.trim_end_matches('/');
        if cfg!(windows) {
            p.to_lowercase()
        } else {
            p.to_owned()
        }
    };
    let mut out = std::collections::BTreeMap::new();
    for h in sessions {
        let (Some(cwd), Some(began), None) = (&h.cwd, h.began, &h.parent) else {
            continue;
        };
        let cwd = folder(cwd);
        let mut from = clis
            .iter()
            .filter(|c| c.began <= began && folder(&c.cwd) == cwd);
        if let (Some(c), None) = (from.next(), from.next()) {
            out.insert(c.pid, h);
        }
    }
    out.into_iter().collect()
}

fn open(path: &Path, wrote: Time) -> io::Result<Option<Hosted>> {
    let mut reader = BufReader::new(fs::File::open(path)?);
    let mut first = Vec::new();
    reader.by_ref().take(TAIL).read_until(b'\n', &mut first)?;
    let meta: Record = serde_json::from_slice(&first)?;
    let p = meta.payload;
    let (Some(id), true) = (text(&p.id), meta.kind == "session_meta") else {
        return Ok(None);
    };
    let mut row = Hosted {
        id,
        model: None,
        effort: None,
        cwd: text(&p.cwd),
        began: p.timestamp.as_str().and_then(|s| s.parse().ok()),
        wrote,
        parent: text(&p.parent_thread_id),
        turn: None,
        turns: None,
        desktop: text(&p.originator).is_some_and(|o| o.eq_ignore_ascii_case("codex desktop")),
        running: false,
        log: Some(path.to_owned()),
    };
    let start = reader.get_ref().metadata()?.len().saturating_sub(TAIL);
    let skip = start > first.len() as u64;
    if skip {
        reader.seek(SeekFrom::Start(start))?;
    }
    let mut bytes = Vec::new();
    reader.take(TAIL).read_to_end(&mut bytes)?;
    // A tail that shows neither a start nor an end is inside a long turn.
    let mut running = skip;
    let (mut clock, mut newest) = (Clock::default(), None);
    for line in bytes.split(|&b| b == b'\n').skip(usize::from(skip)) {
        let Ok(r) = serde_json::from_slice::<Record>(line) else {
            continue;
        };
        let before = newest.replace(line);
        match (r.kind.as_str(), r.payload.kind.as_str()) {
            (Some("turn_context"), _) => {
                row.model = text(&r.payload.model).or(row.model);
                row.effort = text(&r.payload.effort).or(row.effort);
            }
            (Some("event_msg"), Some("task_started")) => {
                running = true;
                row.turn = Some(Turn::Chat);
                // A turn without its end stood since the record before.
                if !clock.rests() {
                    clock.end(before.and_then(stamp), None);
                }
                clock.begin(stamp(line));
            }
            (Some("event_msg"), Some("task_complete" | "turn_aborted")) => {
                running = false;
                clock.end(stamp(line), None);
            }
            (Some("event_msg"), Some("item_completed")) => {
                let item = &r.payload.item;
                let did = codex_item(item.kind.as_str().unwrap_or_default(), &item.parsed_cmd);
                row.turn = did.or(row.turn);
            }
            // Older versions have an event of its own for each.
            (Some("event_msg"), Some(kind)) => {
                row.turn = codex_item(kind, &r.payload.parsed_cmd).or(row.turn);
            }
            _ => {}
        }
    }
    row.running = running;
    // A part of the rollout says nothing of the turns before it.
    clock.seen(newest.and_then(stamp));
    row.turns = (!skip && clock.told()).then_some(clock);
    Ok(Some(row))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_open_turn_of_the_desktop_app_is_a_session() {
        let home = crate::scratch::test_dir("codex-live");
        let day = home.join("sessions/2026/12/20");
        fs::create_dir_all(&day).unwrap();
        let write = |id: &str, originator: &str, events: &[&str]| {
            let mut s = format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"originator\":\"{originator}\",\"timestamp\":\"2026-12-20T10:00:00Z\",\"cwd\":\"/w/wt-T77001\"}}}}\n{{\"type\":\"turn_context\",\"payload\":{{\"model\":\"gpt-x\",\"effort\":\"high\"}}}}\n"
            );
            for e in events {
                s.push_str(&format!(
                    "{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"{e}\",\"message\":\"SECRET\"}}}}\n"
                ));
            }
            fs::write(day.join(format!("rollout-{id}.jsonl")), s).unwrap();
        };
        write("open", "Codex Desktop", &["task_started", "token_count"]);
        write("done", "Codex Desktop", &["task_started", "task_complete"]);
        write("cli", "codex_exec", &["task_started"]);
        fs::write(day.join("rollout-bad.jsonl"), "{\"type\":").unwrap();
        let now = crate::clock::now();
        let rows = Reader::new(&home).read(None, now);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].id, "open");
        assert_eq!(rows[0].model.as_deref(), Some("gpt-x"));
        assert_eq!(rows[0].effort.as_deref(), Some("high"));
        assert!(!format!("{rows:?}").contains("SECRET"));
        // Written before the server started, or silent for an hour.
        let later = now + chrono::Duration::minutes(5);
        assert!(Reader::new(&home).read(Some(later), later).is_empty());
        assert!(
            Reader::new(&home)
                .read(None, now + chrono::Duration::hours(2))
                .is_empty()
        );
        fs::remove_dir_all(home).unwrap();
    }

    struct Home(crate::scratch::Scratch);
    impl Home {
        fn new(name: &str) -> Self {
            let home = crate::scratch::test_dir(name);
            fs::create_dir_all(home.join("sessions")).unwrap();
            Self(home)
        }
        fn write(&self, id: &str, meta: &str, rows: &[String]) {
            let meta =
                format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",{meta}}}}}\n");
            let path = self.0.join(format!("sessions/rollout-{id}.jsonl"));
            fs::write(path, meta + &rows.concat()).unwrap();
        }
    }

    fn event(payload: &str) -> String {
        format!("{{\"type\":\"event_msg\",\"payload\":{{{payload}}}}}\n")
    }

    #[test]
    fn the_time_in_turns_comes_from_the_times_of_a_rollout_read_whole() {
        let home = Home::new("codex-worked");
        let at = |time: &str, kind: &str| {
            format!(
                "{{\"timestamp\":\"2026-12-20T{time}Z\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"{kind}\"}}}}\n"
            )
        };
        let meta = "\"originator\":\"Codex Desktop\",\"timestamp\":\"2026-12-20T10:00:00Z\"";
        let mut rows = vec![
            at("10:00:00", "task_started"),
            at("10:04:00", "token_count"),
            at("10:10:00", "task_complete"),
            at("10:40:00", "task_started"),
            at("10:42:00", "token_count"),
        ];
        home.write("t", meta, &rows);
        let now = crate::clock::now();
        let read = || Reader::new(&home.0).read(None, now).remove(0);
        let turns = read().turns.expect("read whole");
        let look: Time = "2026-12-20T10:45:00Z".parse().unwrap();
        assert_eq!(turns.worked(look, true, None), 15 * 60);
        assert_eq!(turns.worked(look, false, None), 12 * 60);
        // A clock set back before the look: the open turn adds nothing.
        let early: Time = "2026-12-20T10:20:00Z".parse().unwrap();
        assert_eq!(turns.worked(early, true, None), 10 * 60);
        // A turn without its end stood since the record before the next.
        let broken = [
            at("10:00:00", "task_started"),
            at("10:04:00", "token_count"),
            at("11:00:00", "task_started"),
            at("11:05:00", "token_count"),
        ];
        home.write("t", meta, &broken);
        let late: Time = "2026-12-20T11:10:00Z".parse().unwrap();
        let turns = read().turns.unwrap();
        assert_eq!(turns.worked(late, false, None), 9 * 60);
        assert_eq!(turns.worked(late, true, None), 14 * 60);
        // Records without times tell nothing, and neither does a rollout
        // longer than the part that is read.
        home.write("t", meta, &[event("\"type\":\"task_started\"")]);
        assert_eq!(read().turns, None);
        rows.insert(
            0,
            event(&format!(
                "\"type\":\"x\",\"pad\":\"{}\"",
                "x".repeat(TAIL as usize)
            )),
        );
        home.write("t", meta, &rows);
        let long = read();
        assert!(long.running);
        assert_eq!(long.turns, None);
    }

    #[test]
    fn a_turn_is_judged_by_its_completed_items() {
        let home = Home::new("codex-turn");
        let start = || event("\"type\":\"task_started\"");
        let item = |kind: &str, more: &str| {
            event(&format!(
                "\"type\":\"item_completed\",\"item\":{{\"type\":\"{kind}\",\"id\":\"x\"{more}}}"
            ))
        };
        let command = |kinds: &[&str]| {
            let parsed: Vec<_> = kinds
                .iter()
                .map(|k| format!("{{\"type\":\"{k}\",\"cmd\":\"SECRET\"}}"))
                .collect();
            let parsed = parsed.join(",");
            item(
                "CommandExecution",
                &format!(",\"command\":[\"SECRET\"],\"parsed_cmd\":[{parsed}]"),
            )
        };
        let turn = |rows: &[String]| {
            home.write("a", "\"originator\":\"Codex Desktop\"", rows);
            let now = crate::clock::now();
            let rows = Reader::new(&home.0).read(None, now);
            assert!(!format!("{rows:?}").contains("SECRET"));
            rows[0].turn
        };
        let ran = Some(Turn::Work("ran a command"));
        let changed = Some(Turn::Work("changed a file"));
        let chat = Some(Turn::Chat);
        assert_eq!(turn(&[start(), item("AgentMessage", "")]), chat);
        assert_eq!(turn(&[start(), item("Extension", "")]), chat);
        assert_eq!(turn(&[start(), item("McpToolCall", "")]), chat);
        let code = "{\"type\":\"response_item\",\"payload\":{\"type\":\"custom_tool_call\",\"name\":\"exec\"}}\n";
        assert_eq!(turn(&[start(), code.into()]), chat);
        assert_eq!(turn(&[start(), command(&["read", "search"])]), chat);
        assert_eq!(turn(&[start(), command(&["read", "unknown"])]), ran);
        assert_eq!(turn(&[start(), command(&[])]), ran);
        assert_eq!(turn(&[start(), item("FileChange", "")]), changed);
        let old = event("\"type\":\"exec_command_end\",\"parsed_cmd\":[{\"type\":\"unknown\"}]");
        assert_eq!(turn(&[start(), old]), ran);
        // It stays so until the next turn.
        let talk = || item("AgentMessage", "");
        assert_eq!(turn(&[start(), command(&["unknown"]), talk()]), ran);
        let end = event("\"type\":\"task_complete\"");
        let rows = [start(), command(&["unknown"]), end, start(), talk()];
        assert_eq!(turn(&rows), chat);
        // One view follows a session: talk, then work, then talk again.
        let mut view = Reader::new(&home.0);
        let mut rows = vec![start(), talk()];
        for (more, now_is) in [
            (vec![], chat),
            (vec![command(&["unknown"])], ran),
            (
                vec![event("\"type\":\"task_complete\""), start(), talk()],
                chat,
            ),
        ] {
            rows.extend(more);
            home.write("a", "\"originator\":\"Codex Desktop\"", &rows);
            let seen = view.read(None, crate::clock::now());
            assert_eq!(seen[0].turn, now_is, "{} rows", rows.len());
        }
        // Only the tail of a long log is read, and it shows no start.
        let long = format!("{{\"type\":\"x\",\"y\":\"{}\"}}\n", "z".repeat(1000));
        let mut rows = vec![start()];
        rows.extend(std::iter::repeat_n(long, 1100));
        assert_eq!(turn(&rows), None);
    }

    #[test]
    fn a_clis_session_is_found_by_folder_and_start() {
        let home = Home::new("codex-cli");
        let meta = |time: &str, cwd: &str, from: &str| {
            format!(
                "\"originator\":\"{from}\",\"timestamp\":\"2026-12-20T{time}Z\",\"cwd\":\"{cwd}\""
            )
        };
        let rows = |model: &str| {
            [format!(
                "{{\"type\":\"turn_context\",\"payload\":{{\"model\":\"{model}\",\"effort\":\"low\"}}}}\n"
            )]
        };
        let tui = "codex-tui";
        home.write("early", &meta("09:00:00", "/w/shop", tui), &rows("old"));
        home.write("first", &meta("10:01:00", "/w/shop", tui), &rows("model-a"));
        home.write(
            "newer",
            &meta("10:30:00", "/w/shop/", tui),
            &rows("model-b"),
        );
        home.write("other", &meta("10:01:00", "/w/else", tui), &rows("model-c"));
        home.write(
            "app",
            &meta("10:40:00", "/w/shop", "Codex Desktop"),
            &rows("x"),
        );
        let cli = |pid, cwd: &str, began: &str| Cli {
            pid,
            cwd: cwd.into(),
            began: format!("2026-12-20T{began}Z").parse().unwrap(),
        };
        let now = crate::clock::now();
        let found = |clis: &[Cli]| -> Vec<_> {
            let (app, own) = Reader::new(&home.0).sessions(None, clis, now);
            assert!(app.is_empty(), "no app server runs");
            own.into_iter()
                .map(|(pid, h)| (pid, h.model.unwrap()))
                .collect()
        };
        // The newest begun after it started, in its own folder.
        assert_eq!(
            found(&[cli(5, "/w/shop", "10:00:00")]),
            [(5, "model-b".into())]
        );
        assert!(found(&[cli(5, "/w/none", "10:00:00")]).is_empty());
        assert!(found(&[cli(5, "/w/shop", "10:45:00")]).is_empty());
        // Two in one folder: only what one of them alone can have begun.
        assert_eq!(
            found(&[cli(5, "/w/shop", "10:00:00"), cli(6, "/w/shop", "10:15:00")]),
            [(5, "model-a".into())]
        );
    }
}
