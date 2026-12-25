// SPDX-License-Identifier: BSD-3-Clause
//! Who writes to the ledger: its hosts, the agents that write from each, how
//! much and how often, and their newest records. The files are read whole
//! once, on a thread of their own, and then only what was added.
use crate::{
    chain, host,
    identity::{self, Book, Keyrings, Names, Signed, Signer},
    ledger::source,
    report::hourly::parse_time,
    secrets,
};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

type Time = chrono::DateTime<chrono::Utc>;

/// The newest records that are kept of each writer.
const KEPT: usize = 40;
/// Characters of what a record says.
const SHOWN: usize = 200;
/// Minutes that are counted one by one.
pub(super) const MINUTES: usize = 60;
/// Who wrote within so many minutes is being served now.
pub(super) const NOW: i64 = 10;

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Entry {
    pub at: Option<Time>,
    /// Its number in the chain; None: it is in no chain.
    pub number: Option<u64>,
    /// Who signed it; None: nobody did.
    pub signed: Option<Signed>,
    /// What it records, in words.
    pub what: String,
    pub task: String,
    /// What it says most of all.
    pub says: String,
}

impl Entry {
    /// What it is in one line: number, who wrote it, kind, task and words.
    pub fn line(&self, agent: Option<&str>) -> String {
        let number = self.number.map(|n| format!("#{n}"));
        let words = number.as_deref().into_iter().chain(agent);
        let words = words.chain([self.what.as_str(), self.task.as_str()]);
        let words: Vec<_> = words.filter(|w| !w.is_empty()).collect();
        match self.says.is_empty() {
            true => words.join(" "),
            false => format!("{}: {}", words.join(" "), self.says),
        }
    }
}

/// What one key signed.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Key {
    pub records: u64,
    pub last: Option<Time>,
}

/// How much was written, and when.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Use {
    pub records: u64,
    pub bytes: u64,
    pub signed: u64,
    /// Those whose signature is not good.
    pub refused: u64,
    /// Who signed them, by the fingerprint.
    pub keys: BTreeMap<String, Key>,
    /// Those with a number in the chain: older ones could not be signed.
    pub chained: u64,
    pub first: Option<Time>,
    pub last: Option<Time>,
    /// How many in which minute, counted from 1970; only the newest.
    minutes: BTreeMap<i64, u32>,
}

impl Use {
    fn add(&mut self, new: &Entry, bytes: u64) {
        self.records += 1;
        self.bytes += bytes;
        if let Some(signed) = &new.signed {
            let refused = matches!(signed, Signed::Refused(_));
            self.refused += u64::from(refused);
            self.signed += u64::from(!refused);
            for key in signed.keys() {
                let key = self.keys.entry(key.clone()).or_default();
                key.records += 1;
                key.last = key.last.max(new.at);
            }
        }
        self.chained += u64::from(new.number.is_some());
        let Some(at) = new.at else { return };
        self.first = Some(self.first.map_or(at, |t| t.min(at)));
        self.last = self.last.max(Some(at));
        *self.minutes.entry(at.timestamp() / 60).or_default() += 1;
        while self.minutes.len() > MINUTES + 1 {
            self.minutes.pop_first();
        }
    }

    pub fn join(&mut self, other: &Self) {
        self.records += other.records;
        self.bytes += other.bytes;
        self.signed += other.signed;
        self.refused += other.refused;
        for (print, more) in &other.keys {
            let key = self.keys.entry(print.clone()).or_default();
            key.records += more.records;
            key.last = key.last.max(more.last);
        }
        self.chained += other.chained;
        self.first = self.first.into_iter().chain(other.first).min();
        self.last = self.last.max(other.last);
        for (minute, n) in &other.minutes {
            *self.minutes.entry(*minute).or_default() += n;
        }
        while self.minutes.len() > MINUTES + 1 {
            self.minutes.pop_first();
        }
    }

    /// Records in each of the last minutes, the oldest first.
    pub fn each_minute(&self, now: Time) -> impl Iterator<Item = u32> {
        let now = now.timestamp() / 60;
        let ago = (0..MINUTES as i64).rev();
        ago.map(move |ago| self.minutes.get(&(now - ago)).copied().unwrap_or(0))
    }

    /// Records a minute over the last [`NOW`] whole minutes and this one.
    pub fn rate(&self, now: Time) -> f64 {
        let sum: u32 = self.each_minute(now).skip(MINUTES - NOW as usize).sum();
        f64::from(sum) / NOW as f64
    }

    /// Its keys, the one that signed last first.
    pub fn signers(&self) -> Vec<(&str, &Key)> {
        let mut all: Vec<_> = self.keys.iter().map(|(k, of)| (k.as_str(), of)).collect();
        all.sort_by_key(|(_, of)| std::cmp::Reverse(of.last));
        all
    }

    pub fn active(&self, now: Time) -> bool {
        self.last.is_some_and(|t| (now - t).num_minutes() < NOW)
    }
}

/// An agent on a host, or what else wrote there.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Writer {
    pub usage: Use,
    /// The task and run of each of the newest records, the newest first.
    pub newest: VecDeque<Entry>,
}

impl Writer {
    /// The tasks it wrote for lately, the newest first.
    pub fn tasks(&self, now: Time) -> Vec<&str> {
        let mut seen = BTreeSet::new();
        let late = |e: &&Entry| e.at.is_some_and(|t| (now - t).num_minutes() < NOW);
        let tasks = self.newest.iter().filter(late).map(|e| e.task.as_str());
        tasks.filter(|t| !t.is_empty() && seen.insert(*t)).collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Host {
    /// Its ID; empty for the records that name none.
    pub id: String,
    /// How many of its records name no host; see [`Ledger::at_home`].
    pub unnamed: u64,
    pub usage: Use,
    pub writers: BTreeMap<String, Writer>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Ledger {
    pub hosts: BTreeMap<String, Host>,
    /// What its files take on the disk.
    pub bytes: u64,
    pub files: usize,
    /// Whose the keys are that signed, by the fingerprint.
    pub signers: BTreeMap<String, Signer>,
}

impl Ledger {
    #[cfg(test)]
    pub fn records(&self) -> u64 {
        self.hosts.values().map(|h| h.usage.records).sum()
    }

    /// The hosts that a record names.
    pub fn named(&self) -> usize {
        self.hosts.keys().filter(|id| !id.is_empty()).count()
    }

    /// Records from before hosts had a name count for the only host that the
    /// others name. With several hosts nobody can tell, so they stay apart.
    fn at_home(mut self) -> Self {
        if self.named() != 1 {
            return self;
        }
        let Some(old) = self.hosts.remove("") else {
            return self;
        };
        for host in self.hosts.values_mut() {
            host.unnamed = old.usage.records;
            host.usage.join(&old.usage);
            for (agent, from) in &old.writers {
                let writer = host.writers.entry(agent.clone()).or_default();
                writer.usage.join(&from.usage);
                writer.newest.extend(from.newest.iter().cloned());
                let newest = writer.newest.make_contiguous();
                newest.sort_by_key(|e| std::cmp::Reverse(e.at));
                writer.newest.truncate(KEPT);
            }
        }
        self
    }

    /// Whose this key is; one that signed nothing here has no name.
    pub fn signer(&self, key: &str) -> Signer {
        let known = self.signers.get(key).cloned();
        known.unwrap_or_else(|| Book::default().signer(key))
    }

    /// Who signed a record, or that its signature is refused.
    pub fn says(&self, signed: &Signed) -> String {
        identity::say(signed, |key| self.signer(key))
    }

    fn take(&mut self, mut r: Map<String, Value>, bytes: u64, signed: Option<Signed>) {
        let id = first(&r, &[host::ID, host::LOG_ID]);
        // Its revision says what it was made of then: it is the same host.
        let id = id
            .rsplit_once('#')
            .map_or(id.as_str(), |(id, _)| id)
            .to_owned();
        let agent = first(&r, &["agent", "lmagent"]);
        let new = Entry {
            signed,
            ..entry(&mut r)
        };
        let host = self.hosts.entry(id.clone()).or_default();
        host.id = id;
        host.usage.add(&new, bytes);
        let writer = host.writers.entry(agent).or_default();
        writer.usage.add(&new, bytes);
        let after = writer.newest.iter().position(|e| e.at <= new.at);
        let at = after.unwrap_or(writer.newest.len());
        if at < KEPT {
            writer.newest.insert(at, new);
            writer.newest.truncate(KEPT);
        }
    }
}

fn text(value: &Value) -> Option<String> {
    let text = match value {
        Value::Null => return None,
        Value::String(s) => s.trim().to_owned(),
        other => other.to_string(),
    };
    let text: String = text.chars().take(4 * SHOWN).collect();
    let text = secrets::blank(&text).replace(char::is_control, " ");
    let short: String = text.chars().take(SHOWN).collect();
    (!short.is_empty()).then_some(short)
}

fn first(r: &Map<String, Value>, keys: &[&str]) -> String {
    let mut found = keys.iter().filter_map(|k| text(r.get(*k)?));
    found.next().unwrap_or_default()
}

fn what(r: &Map<String, Value>) -> String {
    let kind = first(r, &["type"]);
    let state = r.get("data").and_then(|d| d["status"]["state"].as_str());
    let words = match (state, kind.as_str()) {
        (Some(state), _) => state.trim_start_matches("TASK_STATE_").to_lowercase(),
        (_, "a2a.v1.TaskArtifactUpdateEvent") => "output".into(),
        (_, k) if k.starts_with("dev.cdevents.change.") => {
            let word = k["dev.cdevents.change.".len()..].split('.').next();
            format!("change {}", word.unwrap_or_default())
        }
        _ => match (first(r, &["event"]), first(r, &["kind", "type", "what"])) {
            (event, kind) if event.is_empty() => kind,
            (event, _) if event == chain::EVENT => format!("chain {}", first(r, &["what"])),
            (event, _) => event,
        },
    };
    words.replace(['-', '_'], " ")
}

fn says(r: &Map<String, Value>) -> String {
    if let Some(used) = r.get("used_pct").and_then(Value::as_f64) {
        return format!("{used}% used, {}", first(r, &["window"]));
    }
    if let Some(usd) = r.get("usd_remaining").and_then(Value::as_f64) {
        return format!("${usd:.2} left");
    }
    first(
        r,
        &[
            "result", "title", "reason", "why", "note", "decision", "sub", "model", "lmmodel",
        ],
    )
}

fn entry(r: &mut Map<String, Value>) -> Entry {
    let number = r.get("lmseq").and_then(Value::as_u64);
    chain::strip(r);
    let at = ["ts", "time", "observed_at"].into_iter();
    Entry {
        at: at.filter_map(|k| parse_time(r.get(k)?.as_str()?)).next(),
        number,
        signed: None,
        what: what(r),
        task: first(r, &["task", "lmtask", "subject"]),
        says: says(r),
    }
}

#[derive(Default)]
struct Progress {
    ledger: Ledger,
    /// How far each file was read, up to the end of a line.
    read: BTreeMap<String, u64>,
    /// Who has which key, once a record is signed.
    book: Option<Book>,
    /// Signed records, until the book is there to check them.
    parked: Vec<(Map<String, Value>, u64)>,
}

impl Progress {
    fn follow(&mut self, root: &Path, files: &BTreeMap<String, u64>) {
        // One that got shorter or left was archived or changed: count again.
        let less = |(name, read): (&String, &u64)| files.get(name).is_none_or(|len| len < read);
        if self.read.iter().any(less) {
            *self = Self::default();
        }
        let fresh = self.read.is_empty();
        for (name, len) in files {
            let from = self.read.get(name).copied().unwrap_or(0);
            // What is locked comes as the record that it is, where this
            // computer has the key.
            let mut take = |line: &str, bytes: u64| self.line(line, bytes);
            if from < *len
                && let Ok(to) = source::lines_from(root, name, from, &mut take)
            {
                self.read.insert(name.clone(), to);
            }
        }
        // A key had no name then and may have one now, or its name was one of
        // a keyring: check all again.
        if !fresh && self.names() {
            *self = Self::default();
            return self.follow(root, files);
        }
        self.check(root);
        self.ledger.bytes = files.values().sum();
        self.ledger.files = files.len();
    }

    /// Whether what was just read may give a key another name.
    fn names(&self) -> bool {
        let nameless = self.ledger.signers.values().any(|s| s.name.is_none());
        let named = |(r, _): &(Map<String, Value>, u64)| {
            let event = r.get("event").and_then(Value::as_str);
            event == Some(identity::keyring::EVENT)
                || nameless && matches!(event, Some(identity::IDENTITY | host::EVENT))
        };
        self.parked.iter().any(named)
    }

    /// Say of the signed records that were just read who signed them.
    fn check(&mut self, root: &Path) {
        let parked = std::mem::take(&mut self.parked);
        if parked.is_empty() {
            return;
        }
        let parked: Vec<_> = parked
            .into_iter()
            .map(|(r, bytes)| (Value::Object(r), bytes))
            .collect();
        // The book knows no statement that came after it was read, and no
        // key that was made then.
        let new = |book: &Book| {
            parked.iter().any(|(r, _)| {
                r["sig"].is_string()
                    || matches!(r["event"].as_str(), Some(identity::IDENTITY | host::EVENT))
                    || matches!(book.signed(r), Some(Signed::Unknown(_)))
            })
        };
        let book = match self.book.take().filter(|book| !new(book)) {
            Some(book) => book,
            None => match Book::load(root, false) {
                Ok(book) => book,
                Err(_) => {
                    // Asked again next time; the chain's line says why.
                    let back = |(r, bytes)| match r {
                        Value::Object(r) => Some((r, bytes)),
                        _ => None,
                    };
                    self.parked = parked.into_iter().filter_map(back).collect();
                    return;
                }
            },
        };
        // The attached files are read only for a key that nobody here has.
        let unknown = |r: &Value| matches!(book.signed(r), Some(Signed::Unknown(_)));
        let other = |s: &Signer| s.name.is_none() || s.keyring.is_some();
        let rings = match parked.iter().any(|(r, _)| unknown(r))
            || self.ledger.signers.values().any(other)
        {
            true => Keyrings::load(root),
            false => Keyrings::default(),
        };
        let names = Names {
            book: &book,
            rings: &rings,
        };
        for (r, bytes) in parked {
            let signed = names.signed(&r);
            if let Value::Object(r) = r {
                self.ledger.take(r, bytes, signed);
            }
        }
        let hosts = self.ledger.hosts.values();
        let keys = hosts.flat_map(|h| h.usage.keys.keys());
        self.ledger.signers = keys.map(|k| (k.clone(), names.signer(k))).collect();
        self.book = Some(book);
    }

    /// Take a line that is `bytes` long in its file.
    fn line(&mut self, line: &str, bytes: u64) {
        let Ok(Value::Object(r)) = serde_json::from_str(line) else {
            return;
        };
        let says = |key: &str| r.get(key).and_then(Value::as_str).unwrap_or_default();
        let place = says("lmsig");
        let signed = !says("sig").is_empty() || !place.is_empty() && !place.starts_with("none");
        let names = [identity::IDENTITY, identity::keyring::EVENT, host::EVENT];
        match signed || names.contains(&says("event")) {
            true => self.parked.push((r, bytes)),
            false => self.ledger.take(r, bytes, None),
        }
    }
}

/// Follows the files on a thread, so that no look waits for them.
#[derive(Default)]
pub(super) struct Reader {
    read: Arc<Mutex<Progress>>,
    last: Arc<Mutex<Arc<Ledger>>>,
    busy: Arc<AtomicBool>,
    seen: BTreeMap<String, u64>,
}

impl Reader {
    /// What is known by now.
    pub fn poll(&mut self, root: &Path) -> Arc<Ledger> {
        let files = source::sizes(root);
        if files != self.seen && !self.busy.swap(true, Ordering::AcqRel) {
            let (read, last) = (self.read.clone(), self.last.clone());
            let (busy, now) = (self.busy.clone(), files.clone());
            let root = root.to_owned();
            let work = move || {
                /// Also when the work ends by a fault, the next one runs.
                struct Done(Arc<AtomicBool>);
                impl Drop for Done {
                    fn drop(&mut self) {
                        self.0.store(false, Ordering::Release);
                    }
                }
                let _done = Done(busy);
                let mut read = read.lock().unwrap_or_else(|e| e.into_inner());
                read.follow(&root, &now);
                let new = Arc::new(read.ledger.clone().at_home());
                *last.lock().unwrap_or_else(|e| e.into_inner()) = new;
            };
            let name = std::thread::Builder::new().name("aeon-ledger".into());
            match name.spawn(work) {
                Ok(_) => self.seen = files,
                Err(_) => self.busy.store(false, Ordering::Release),
            }
        }
        self.last.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// The state of the whole chain in a few words, and what it says of old lines
/// that it has sealed.
pub(super) fn state(status: &chain::Status) -> (String, Option<String>) {
    let state = match (status.word(), &status.head) {
        ("whole", Some((n, _))) => format!("chain whole, {n} records"),
        ("none", _) => "no chain yet".into(),
        (word, _) => format!("chain {word}"),
    };
    (state, status.say_sealed())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn read(root: &Path) -> Progress {
        let mut read = Progress::default();
        read.follow(root, &source::sizes(root));
        read
    }

    #[test]
    fn records_count_for_their_host_and_agent() {
        let root = crate::scratch::test_dir("writers");
        let dir = crate::store::ledger_dir(&root);
        fs::create_dir_all(&dir).unwrap();
        let events = concat!(
            r#"{"data":{"status":{"state":"TASK_STATE_COMPLETED"}},"lmagent":"Reef","lmtask":"L1","lmhost":"desk#2","time":"2026-12-20T10:00:03Z","type":"a2a.v1.TaskStatusUpdateEvent","lmseq":7,"lmsig":"SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA ed25519 xyz"}"#,
            "\n{\"half\":"
        );
        fs::write(root.join("events.jsonl"), events).unwrap();
        let records = concat!(
            r#"{"event":"probe","agent":"Kelp","ts":"2026-12-20T10:00:01Z","used_pct":37.0,"window":"weekly"}"#,
            "\nno record\n",
            r#"{"event":"outcome","agent":"Reef","task":"L2","host_id":"desk#3","ts":"2026-12-20T09:59:09Z","result":"landed","lmsig":"none: no key"}"#,
            "\n"
        );
        fs::write(dir.join("a.jsonl"), records).unwrap();
        let mut all = read(&root);
        let ledger = &all.ledger;
        assert_eq!((ledger.records(), ledger.named(), ledger.files), (3, 1, 2));
        assert_eq!(ledger.bytes, (events.len() + records.len()) as u64);
        let reef = &ledger.hosts["desk"].writers["Reef"];
        let of = &reef.usage;
        assert_eq!((of.records, of.signed, of.chained), (2, 1, 1));
        let said: Vec<_> = reef
            .newest
            .iter()
            .map(|e| (e.what.as_str(), e.says.as_str()))
            .collect();
        assert_eq!(said, [("completed", ""), ("outcome", "landed")]);
        assert_eq!(reef.newest[0].number, Some(7));
        assert_eq!(
            ledger.hosts[""].writers["Kelp"].newest[0].says,
            "37% used, weekly"
        );
        let now = parse_time("2026-12-20T10:05:00Z").unwrap();
        assert_eq!(reef.usage.rate(now), 0.2);
        assert_eq!(reef.tasks(now), ["L1", "L2"]);
        assert!(reef.usage.active(now));
        let later = parse_time("2026-12-20T10:30:00Z").unwrap();
        assert!(!reef.usage.active(later) && reef.tasks(later).is_empty());

        // What is added counts once, a shorter file from its start.
        let more = format!("{records}{}\n", r#"{"event":"probe","agent":"Kelp"}"#);
        fs::write(dir.join("a.jsonl"), more).unwrap();
        all.follow(&root, &source::sizes(&root));
        assert_eq!(all.ledger.records(), 4);
        fs::write(dir.join("a.jsonl"), "").unwrap();
        all.follow(&root, &source::sizes(&root));
        assert_eq!(all.ledger.records(), 1);
    }

    /// A locked record counts for who wrote it where its key is, and names
    /// nobody where it is not.
    #[test]
    fn locked_records_count_for_who_wrote_them_where_the_key_is() {
        use crate::chain::sealed_tests::{copied, encrypted};
        let sealed = encrypted("writers-locked");
        let root = &sealed.root;
        let add = |task: &str| {
            let record = serde_json::json!({"event": "outcome", "agent": "Reef", "task": task,
                "ts": "2026-12-20T09:59:09Z", "result": "landed"});
            let Value::Object(record) = record else {
                unreachable!()
            };
            chain::append(root, chain::Log::Records, record).unwrap();
        };
        let reef = |all: &Progress| {
            let hosts = all.ledger.hosts.values();
            let mut reef = hosts.filter_map(|host| host.writers.get("Reef"));
            reef.next()
                .map(|w| (w.usage.records, w.newest[0].says.clone()))
        };
        add("L1");
        let mut all = read(root);
        assert_eq!(reef(&all), Some((1, "landed".into())));
        // What is added counts once.
        add("L2");
        all.follow(root, &source::sizes(root));
        assert_eq!(reef(&all).map(|of| of.0), Some(2));
        let other = copied(root, "writers-locked-copy");
        assert_eq!(reef(&read(&other)), None);
    }

    /// A key that signs counts, one that is only named does not, and a name
    /// that comes later is given to what is there.
    #[test]
    fn records_count_for_the_key_that_signed_them() {
        let (root, print) = identity::tests::who::sample("writers-signed");
        let mut all = read(&root);
        let host = &all.ledger.hosts["desk"];
        let reef = &host.writers["Reef"].usage;
        assert_eq!(
            (reef.signed, reef.refused, reef.keys[&print].records),
            (1, 0, 1)
        );
        assert_eq!(reef.keys[&print].last, reef.last);
        let kelp = &host.writers["Kelp"].usage;
        assert_eq!((kelp.signed, kelp.refused, kelp.keys.len()), (1, 1, 1));
        assert!(
            !kelp.keys.contains_key(&print),
            "its signature does not fit"
        );
        assert_eq!(all.ledger.signer(&print).say(), "machine · desk");
        let whole = all.ledger.clone();
        // What is added is checked the same way as what was there.
        let mut late = Progress::default();
        let records = crate::store::records_file(&root);
        let text = fs::read_to_string(&records).unwrap();
        let half = text.match_indices('\n').nth(4).unwrap().0 + 1;
        fs::write(&records, &text[..half]).unwrap();
        late.follow(&root, &source::sizes(&root));
        fs::write(&records, &text).unwrap();
        late.follow(&root, &source::sizes(&root));
        assert_eq!(late.ledger, whole);
        all.follow(&root, &source::sizes(&root));
        assert_eq!(all.ledger, whole);
    }

    /// A name of an attached file shows with the file, and leaves with it. So
    /// does what only the key in it could tell: that a signature is not good.
    #[test]
    fn a_keyring_names_a_key_while_it_is_attached() {
        use identity::tests::who::{sample, stranger};
        let (root, _) = sample("writers-keyring");
        let key = crate::sign::Public::Ed25519(stranger().verifying_key());
        let print = key.fingerprint();
        let bad = serde_json::json!({"event": "end", "run_id": "l5", "agent": "Kelp", "host_id": "desk#1", "exit": 0});
        let bad = bad.as_object().unwrap().clone();
        let sign = |_: &str| Ok(format!("{print} ed25519 {}", "A".repeat(86) + "=="));
        chain::append_signed(&root, chain::Log::Records, bad, &sign).unwrap();
        let mut all = read(&root);
        let mut now = |words: &[&str]| {
            if !words.is_empty() {
                identity::tests::command(&root, words);
            }
            all.follow(&root, &source::sizes(&root));
            let of = &all.ledger;
            let kelp = &of.hosts["desk"].writers["Kelp"].usage;
            (of.signer(&print).say(), kelp.signed, kelp.refused)
        };
        let bare = now(&[]);
        assert!(bare.0.ends_with(", no name known"), "{bare:?}");
        assert_eq!((bare.1, bare.2), (2, 1), "nobody can check them");
        fs::write(root.join("friends"), format!("carl {}", key.line())).unwrap();
        let path = root.join("friends").to_str().unwrap().to_owned();
        let named = "carl (keyring friends), not an identity here".to_owned();
        assert_eq!(now(&["keyring", "attach", &path]), (named, 1, 2));
        assert_eq!(now(&["keyring", "detach", "friends"]), bare);
        // An identity made now did not sign what was there before.
        let path = root.join("carl.pub");
        fs::write(&path, key.line()).unwrap();
        let path = path.to_str().unwrap();
        let after = now(&["add", "Carl", "--public-key", path]);
        assert_eq!((after.1, after.2), (0, 3));
    }

    #[test]
    fn records_without_a_host_count_for_the_only_one_that_is_named() {
        let line = |host: &str, agent: &str, task: &str, minute: u32| {
            let line = format!(
                r#"{{"event":"end","agent":"{agent}","task":"{task}","ts":"2026-12-20T10:{minute:02}:00Z"{host}}}"#
            );
            let bytes = line.len() as u64;
            (serde_json::from_str(&line).unwrap(), bytes)
        };
        let desk = r#","host_id":"desk""#;
        let take = |ledger: &mut Ledger, (r, bytes)| ledger.take(r, bytes, None);
        let mut ledger = Ledger::default();
        take(&mut ledger, line("", "Reef", "L1", 1));
        assert_eq!(ledger.clone().at_home(), ledger, "no host is named");
        take(&mut ledger, line(desk, "Reef", "L2", 2));
        take(&mut ledger, line("", "Reef", "L3", 3));
        let (kelp, bytes) = line("", "Kelp", "L4", 0);
        ledger.take(kelp, bytes, Some(Signed::Refused("it is damaged".into())));
        let home = ledger.clone().at_home();
        assert_eq!(home.hosts.keys().collect::<Vec<_>>(), ["desk"]);
        let host = &home.hosts["desk"];
        assert_eq!((host.usage.records, host.unnamed), (4, 3));
        assert_eq!((host.usage.refused, host.usage.signed), (1, 0));
        assert_eq!(
            host.usage.bytes,
            ledger.hosts.values().map(|h| h.usage.bytes).sum::<u64>()
        );
        let at = |m: &str| parse_time(&format!("2026-12-20T10:{m}:00Z"));
        assert_eq!((host.usage.first, host.usage.last), (at("00"), at("03")));
        assert_eq!(host.usage.rate(at("05").unwrap()), 0.4);
        let tasks = |w: &Writer| w.newest.iter().map(|e| e.task.clone()).collect::<Vec<_>>();
        assert_eq!(tasks(&host.writers["Reef"]), ["L3", "L2", "L1"]);
        assert_eq!(host.writers["Kelp"].usage.records, 1);
        take(&mut ledger, line(r#","host_id":"shed""#, "Reef", "L5", 5));
        assert_eq!(
            ledger.clone().at_home(),
            ledger,
            "either may have written them"
        );
    }

    #[test]
    fn a_reader_gets_the_ledger_from_its_thread_and_keeps_few_records() {
        let root = crate::scratch::test_dir("writers-many");
        let line = |i: usize| {
            let host = if i == 499 {
                ",\"host_id\":\"desk\""
            } else {
                ""
            };
            format!("{{\"event\":\"e\",\"task\":\"L{i}\"{host}}}\n")
        };
        let all: String = (0..500).map(line).collect();
        fs::write(root.join("events.jsonl"), all).unwrap();
        let mut reader = Reader::default();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while reader.poll(&root).records() < 500 {
            assert!(std::time::Instant::now() < end, "it was never read");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let ledger = reader.poll(&root);
        assert_eq!(ledger.hosts.len(), 1, "the unnamed ones are the desk's");
        let newest = &ledger.hosts["desk"].writers[""].newest;
        assert_eq!((newest.len(), newest[0].task.as_str()), (KEPT, "L499"));
    }
}
