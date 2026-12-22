// SPDX-License-Identifier: BSD-3-Clause
//! The conversations the Grok Bot desktop app has open (T1747). The app
//! keeps its state in `sand-client-persistence`, one JSON file per key; the
//! file name is the key in lower-case base32. Three keys of an account are
//! read: the selected conversation, the list of conversations and a
//! conversation's transcript. Of those only ids, titles and entry types are
//! parsed: message text is skipped by the parser and nothing is stored or
//! logged. No other file of the app is opened. A key, version or shape that
//! is not the known one gives no conversation, never an error.
use super::turn::Turn;
use chrono::{DateTime, Utc};
use serde::{Deserialize, de::DeserializeOwned};
use std::{
    collections::HashMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::SystemTime,
};

type Time = DateTime<Utc>;
/// The app trims a transcript to 200 entries and 768 Ki characters.
const MAX: u64 = 4 << 20;
/// The app keeps a few files per conversation.
const FILES: usize = 4096;
/// The format of each key has a version of its own.
const SELECTION: u64 = 1;
const ROSTER: u64 = 4;
const TRANSCRIPT: u64 = 1;

#[derive(Clone, Debug, PartialEq)]
pub struct Chat {
    pub id: String,
    /// The conversation's title, else the name of the bot it is with.
    pub name: Option<String>,
    /// When its transcript last changed.
    pub wrote: Time,
    /// What its turn did. The transcript shows work, but leaves entries out,
    /// so one that shows none does not prove that there was none.
    pub turn: Option<Turn>,
}

#[derive(Deserialize)]
struct Slice<T> {
    #[serde(rename = "schemaVersion")]
    version: u64,
    value: T,
}
#[derive(Deserialize)]
struct Selection {
    #[serde(rename = "agentId")]
    agent: Option<String>,
}
#[derive(Deserialize)]
struct Roster {
    rows: Vec<Row>,
}
#[derive(Deserialize)]
struct Row {
    id: String,
    title: Option<String>,
    name: Option<String>,
}
#[derive(Deserialize)]
struct Transcript {
    entries: Vec<Entry>,
    #[serde(rename = "cloudAgentPeerIds", default)]
    cloud: Vec<String>,
}
#[derive(Deserialize)]
struct Entry {
    kind: String,
    role: Option<String>,
    message: Option<Typed>,
    event: Option<Typed>,
    #[serde(rename = "fromAgent")]
    from: Option<Peer>,
}
#[derive(Deserialize)]
struct Typed {
    #[serde(rename = "type")]
    kind: Option<String>,
}
#[derive(Deserialize)]
struct Peer {
    id: String,
}

/// The work an entry shows, if any.
fn work(e: &Entry, cloud: &[String]) -> Option<Turn> {
    let kind = |t: &Option<Typed>| t.as_ref().and_then(|t| t.kind.clone()).unwrap_or_default();
    match e.kind.as_str() {
        "tool-call" => Some(Turn::Work("used a tool")),
        "event" if kind(&e.event) == "cloud-agent-launched" => {
            Some(Turn::Work("started a cloud agent"))
        }
        "send-message" if kind(&e.message) == "cursor-agent" => {
            Some(Turn::Work("started a cloud agent"))
        }
        "message" if e.from.as_ref().is_some_and(|p| cloud.contains(&p.id)) => {
            Some(Turn::Work("a cloud agent works in it"))
        }
        _ => None,
    }
}

/// What the latest turn did: everything since the person last wrote.
fn turn(t: &Transcript) -> Option<Turn> {
    let person =
        |e: &&Entry| e.kind == "message" && e.role.as_deref() == Some("user") && e.from.is_none();
    let latest = t.entries.iter().rev().take_while(|e| !person(e));
    { latest }.find_map(|e| work(e, &t.cloud))
}

/// Lower-case base32 without padding, as text.
fn decode(name: &str) -> Option<String> {
    let (mut bits, mut n, mut out) = (0u32, 0, Vec::new());
    for c in name.bytes() {
        let v = match c {
            b'a'..=b'z' => c - b'a',
            b'2'..=b'7' => c - b'2' + 26,
            _ => return None,
        };
        bits = bits << 5 | u32::from(v);
        n += 5;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
            bits &= (1 << n) - 1;
        }
    }
    String::from_utf8(out).ok()
}

type Stamp = (SystemTime, u64);

struct Found {
    path: PathBuf,
    stamp: Stamp,
    account: String,
    slice: String,
}

fn parse<T: DeserializeOwned>(path: &Path, version: u64) -> Option<T> {
    let mut raw = Vec::new();
    let file = fs::File::open(path).ok()?;
    file.take(MAX + 1).read_to_end(&mut raw).ok()?;
    if raw.len() as u64 > MAX {
        return None;
    }
    let slice: Slice<T> = serde_json::from_slice(&raw).ok()?;
    (slice.version == version).then_some(slice.value)
}

/// Reads one folder; a transcript that did not change is not read again.
pub struct Reader {
    dir: PathBuf,
    seen: HashMap<PathBuf, (Stamp, Option<Option<Turn>>)>,
}

impl Reader {
    /// None where the app's folder is not known.
    pub fn new() -> Option<Self> {
        Some(Self {
            dir: folder()?,
            seen: HashMap::new(),
        })
    }

    fn files(&self) -> Vec<Found> {
        let Ok(dir) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        dir.take(FILES)
            .filter_map(|e| {
                let path = e.ok()?.path();
                let key = decode(path.file_name()?.to_str()?.strip_suffix(".blob")?)?;
                let rest = key.strip_prefix("sand.client.slice.account.")?;
                let (account, slice) = rest.split_once('.')?;
                let wanted = matches!(slice, "selection.last-agent" | "roster.last-roster")
                    || slice.starts_with("transcript.replicas.");
                let meta = wanted.then(|| path.symlink_metadata())?.ok()?;
                let stamp = (meta.modified().ok()?, meta.len());
                meta.is_file().then(|| Found {
                    account: account.to_owned(),
                    slice: slice.to_owned(),
                    path,
                    stamp,
                })
            })
            .collect()
    }

    /// The selected conversation, and those that changed within the hour
    /// since the app `began`.
    pub fn read(&mut self, began: Option<Time>, now: Time) -> Vec<Chat> {
        let mut files = self.files();
        // Another account's files stay behind when the person changes it.
        let newest = files.iter().max_by_key(|f| f.stamp.0);
        let Some(account) = newest.map(|f| f.account.clone()) else {
            return Vec::new();
        };
        files.retain(|f| f.account == account);
        let of = |slice: &str| files.iter().find(|f| f.slice == slice);
        let selected = of("selection.last-agent")
            .and_then(|f| parse::<Selection>(&f.path, SELECTION))
            .and_then(|s| s.agent);
        let roster = of("roster.last-roster")
            .and_then(|f| parse::<Roster>(&f.path, ROSTER))
            .map_or(Vec::new(), |r| r.rows);
        let mut seen = HashMap::new();
        let mut out = Vec::new();
        for f in &files {
            let Some(id) = f.slice.strip_prefix("transcript.replicas.") else {
                continue;
            };
            let wrote = Time::from(f.stamp.0);
            let recent = (now - wrote).num_seconds() < super::claude_live::SILENT_S
                && began.is_none_or(|t| wrote >= t);
            if selected.as_deref() != Some(id) && !recent {
                continue;
            }
            let read = match self.seen.remove(&f.path) {
                Some((stamp, read)) if stamp == f.stamp => read,
                _ => parse::<Transcript>(&f.path, TRANSCRIPT).map(|t| turn(&t)),
            };
            seen.insert(f.path.clone(), (f.stamp, read));
            let Some(turn) = read else { continue };
            let row = roster.iter().find(|r| r.id == id);
            let said = |s: &Option<String>| s.clone().filter(|s| !s.trim().is_empty());
            out.push(Chat {
                id: id.to_owned(),
                name: row.and_then(|r| said(&r.title).or_else(|| said(&r.name))),
                wrote,
                turn,
            });
        }
        self.seen = seen;
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }
}

/// Where the app keeps its state; known for Windows only.
fn folder() -> Option<PathBuf> {
    let roaming = std::env::var_os("APPDATA").filter(|_| cfg!(windows))?;
    Some(Path::new(&roaming).join("Grok Bot/sand-client-persistence"))
}

#[cfg(test)]
#[path = "grok_bot_tests.rs"]
mod tests;
