// SPDX-License-Identifier: BSD-3-Clause
//! One explicit request per run. Only the unprivileged client touches state.
use super::{EventCollector, ExtensionEvent, FieldValue, Observation};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, BufRead},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
};

const BATCH: usize = 64;
const MAX_RECORD: usize = 8192;

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Status,
    Start,
    Stop,
}

fn directory() -> io::Result<PathBuf> {
    let key = if cfg!(windows) {
        "LOCALAPPDATA"
    } else {
        "HOME"
    };
    std::env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(".aeon-deep"))
        .ok_or_else(|| io::Error::other("missing user state directory"))
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

// Never wait for another run. The OS releases this lock even on abnormal exit.
fn lock(dir: &Path) -> io::Result<Option<crate::HeldLock>> {
    let file = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("lease"))?;
    crate::HeldLock::try_new(file)
}

impl Command {
    pub fn execute(self) -> io::Result<&'static str> {
        self.at(&directory()?)
    }

    fn at(self, dir: &Path) -> io::Result<&'static str> {
        let armed = dir.join("armed");
        let running = dir.join("running");
        if self == Self::Start {
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.recursive(true).create(dir)?;
        } else if !dir.try_exists()? {
            return Ok("deep: off");
        }
        if self == Self::Stop {
            // A concurrent claim renames armed to running, in that order.
            remove(&armed)?;
            remove(&running)?;
            return Ok("deep: off");
        }
        let Some(_lease) = lock(dir)? else {
            return Ok(if running.try_exists()? {
                "deep: running"
            } else {
                "deep: busy"
            });
        };
        if self == Self::Start {
            remove(&running)?;
            if !armed.try_exists()? {
                File::create_new(&armed)?;
            }
        }
        let armed = armed.try_exists()?;
        Ok(if armed && cfg!(target_os = "linux") {
            "deep: armed for the next run (tree process names, file paths and network endpoints via optional Linux helper)"
        } else if armed && cfg!(windows) {
            "deep: armed for the next run (tree file paths and TCP endpoints; ETW needs admin)"
        } else if armed {
            "deep: armed for the next run (tree file paths and network endpoints; native tracing unavailable in this build)"
        } else {
            "deep: off"
        })
    }
}

struct Lease {
    _file: crate::HeldLock,
    marker: PathBuf,
}

impl Lease {
    fn claim(dir: &Path) -> io::Result<Option<Self>> {
        let armed = dir.join("armed");
        if !armed.try_exists()? {
            return Ok(None);
        }
        let Some(file) = lock(dir)? else {
            return Ok(None);
        };
        let marker = dir.join("running");
        remove(&marker)?;
        fs::rename(armed, &marker)?;
        Ok(Some(Self {
            _file: file,
            marker,
        }))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let _ = remove(&self.marker);
    }
}

/// Nonblocking client of a helper. Never wait for a grant, input or shutdown
/// on the sampler thread. Disconnects are errors; empty queues return Ok(None).
pub trait Collector {
    fn start(&mut self, tree: &Observation) -> io::Result<()>;
    fn poll(&mut self, _: &Observation) -> io::Result<Option<Event>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "collector requires a record consumer",
        ))
    }
    fn poll_record(&mut self, tree: &Observation) -> io::Result<Option<Record>> {
        self.poll(tree).map(|event| event.map(Record::Event))
    }
    fn stop(&mut self);
}

#[derive(Debug, PartialEq)]
pub enum Event {
    Process {
        pid: u32,
        exiting: bool,
        comm: String,
    },
    File {
        pid: u32,
        op: String,
        path: String,
    },
    Net {
        pid: u32,
        proto: String,
        remote: String,
    },
}

impl Event {
    fn pid(&self) -> u32 {
        match self {
            Self::Process { pid, .. } | Self::File { pid, .. } | Self::Net { pid, .. } => *pid,
        }
    }

    fn action(self) -> ExtensionEvent {
        match self {
            Self::Process { pid, exiting, comm } => ExtensionEvent {
                kind: if exiting {
                    "kernel_exit"
                } else {
                    "kernel_exec"
                }
                .into(),
                fields: vec![
                    ("pid".into(), FieldValue::U64(pid.into())),
                    ("comm".into(), FieldValue::Str(comm)),
                ],
            },
            Self::File { pid, op, path } => ExtensionEvent::file_event(pid, op, path),
            Self::Net { pid, proto, remote } => ExtensionEvent::net_event(pid, proto, remote),
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Record {
    Event(Event),
    Fork { pid: u32, parent: u32 },
    Transfer(Transfer),
    Loss(Loss),
    // Decoders with their own process scope have already checked membership.
    Attributed(ExtensionEvent),
    Ignored,
}

impl Record {
    fn into_event(self) -> io::Result<Event> {
        match self {
            Self::Event(event) => Ok(event),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "deep record requires a record consumer",
            )),
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Transfer {
    pid: u32,
    proto: &'static str,
    remote: String,
    sending: bool,
    bytes: u64,
}

impl Transfer {
    fn action(self) -> ExtensionEvent {
        let mut event = ExtensionEvent::net_event(self.pid, self.proto, self.remote);
        let direction = if self.sending { "send" } else { "receive" };
        event.fields.extend([
            ("direction".into(), FieldValue::Str(direction.into())),
            ("bytes".into(), FieldValue::U64(self.bytes)),
        ]);
        event
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Loss {
    dropped_events: u64,
    lost_buffers: u64,
}

impl Loss {
    fn add(&mut self, other: Self) {
        self.dropped_events = self.dropped_events.saturating_add(other.dropped_events);
        self.lost_buffers = self.lost_buffers.saturating_add(other.lost_buffers);
    }

    fn action(self, total: Self) -> ExtensionEvent {
        ExtensionEvent {
            kind: "deep_loss".into(),
            fields: [
                ("dropped_events", self.dropped_events),
                ("lost_buffers", self.lost_buffers),
                ("total_dropped_events", total.dropped_events),
                ("total_lost_buffers", total.lost_buffers),
            ]
            .map(|(key, value)| (key.into(), FieldValue::U64(value)))
            .into(),
        }
    }
}

#[derive(Default)]
struct ProcessScope {
    sampled: BTreeSet<u32>,
    children: BTreeSet<u32>,
    // A snapshot can lag an exit or reuse. A continuous entry for such a
    // PID cannot establish ownership again without a new in-tree fork.
    retired: BTreeSet<u32>,
}

impl ProcessScope {
    fn update(&mut self, pids: impl IntoIterator<Item = u32>) {
        self.sampled = pids
            .into_iter()
            .filter(|p| !matches!(*p, 0 | u32::MAX))
            .collect();
        self.retired.retain(|pid| self.sampled.contains(pid));
    }

    fn contains(&self, pid: u32) -> bool {
        self.children.contains(&pid)
            || (self.sampled.contains(&pid) && !self.retired.contains(&pid))
    }

    fn exit(&mut self, pid: u32) {
        self.children.remove(&pid);
        if self.sampled.contains(&pid) {
            self.retired.insert(pid);
        }
    }

    fn fork(&mut self, pid: u32, parent: u32) {
        if matches!(pid, 0 | u32::MAX) || pid == parent {
            return;
        }
        // A start replaces any previously tracked generation of this PID.
        self.exit(pid);
        if self.contains(parent) && self.children.len() < 4096 {
            self.retired.remove(&pid);
            self.children.insert(pid);
        }
    }
}

pub struct Session<C: Collector> {
    client: Option<C>,
    started: bool,
    previous: BTreeSet<u32>,
    scope: ProcessScope,
    total_loss: Loss,
    pre_scoped: bool,
    lease: Option<Lease>,
}

impl<C: Collector> Session<C> {
    pub fn new(client: C) -> Self {
        Self::with_client(Some(client))
    }

    fn with_client(client: Option<C>) -> Self {
        Self {
            client,
            started: false,
            previous: Default::default(),
            scope: ProcessScope::default(),
            total_loss: Loss::default(),
            pre_scoped: false,
            lease: None,
        }
    }

    pub fn stop(&mut self) {
        if let Some(mut client) = self.client.take() {
            let _ = catch_unwind(AssertUnwindSafe(move || client.stop()));
        }
        self.lease = None;
    }
}

impl<C: Collector> Drop for Session<C> {
    fn drop(&mut self) {
        self.stop();
    }
}

impl<C: Collector> EventCollector for Session<C> {
    fn poll(&mut self, tree: &Observation) -> Vec<ExtensionEvent> {
        let mut events = Vec::new();
        if self.lease.as_ref().is_some_and(|l| !l.marker.exists()) {
            self.stop();
        }
        let Some(client) = self.client.as_mut() else {
            return events;
        };
        self.scope.update(tree.processes.iter().map(|p| p.pid));
        let mut loss = Loss::default();
        let result = catch_unwind(AssertUnwindSafe(|| -> io::Result<()> {
            if !self.started {
                client.start(tree)?;
                self.started = true;
            }
            for _ in 0..BATCH {
                let Some(record) = client.poll_record(tree)? else {
                    break;
                };
                match record {
                    Record::Event(event) => {
                        let pid = event.pid();
                        let live = self.scope.contains(pid);
                        let departed = if matches!(event, Event::Process { exiting: true, .. }) {
                            self.scope.exit(pid);
                            self.previous.remove(&pid)
                        } else {
                            false
                        };
                        if live || departed || self.pre_scoped {
                            events.push(event.action());
                        }
                    }
                    Record::Fork { pid, parent } => self.scope.fork(pid, parent),
                    Record::Transfer(transfer) if self.scope.contains(transfer.pid) => {
                        events.push(transfer.action());
                    }
                    Record::Attributed(action) => events.push(action),
                    Record::Loss(delta) => {
                        if delta != Loss::default() {
                            self.scope.children.clear();
                        }
                        loss.add(delta);
                    }
                    Record::Transfer(_) | Record::Ignored => {}
                }
            }
            Ok(())
        }));
        self.previous = self
            .scope
            .sampled
            .iter()
            .copied()
            .filter(|p| self.scope.contains(*p))
            .collect();
        if loss != Loss::default() {
            self.total_loss.add(loss);
            events.push(loss.action(self.total_loss));
        }
        let Err(error) = result.unwrap_or_else(|_| Err(io::Error::other("collector panic"))) else {
            return events;
        };
        // A child can report a privilege or kernel refusal asynchronously,
        // after the transport itself has started successfully.
        let state = if !self.started
            || matches!(
                error.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported
            ) {
            "refused"
        } else {
            "lost"
        };
        self.stop();
        eprintln!("deep {state}: {error}");
        events.push(ExtensionEvent {
            kind: "deep_state".into(),
            fields: vec![
                ("state".into(), super::FieldValue::Str(state.into())),
                ("reason".into(), super::FieldValue::Str(error.to_string())),
            ],
        });
        events
    }
}

#[cfg(windows)]
mod etw;
#[cfg(windows)]
use etw::Native;
#[cfg(windows)]
pub use etw::{helper, system_events};
#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(target_os = "linux")]
use linux::Native;
#[cfg(not(any(target_os = "linux", windows)))]
#[derive(Default)]
struct Native;
#[cfg(not(any(target_os = "linux", windows)))]
impl Collector for Native {
    fn start(&mut self, _: &Observation) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "native tracing unavailable",
        ))
    }
    fn poll(&mut self, _: &Observation) -> io::Result<Option<Event>> {
        Ok(None)
    }
    fn stop(&mut self) {}
}

pub fn for_run() -> impl EventCollector {
    let mut session = attach(directory(), Native::default);
    // ETW's decoder checks the recorded lifetime in the helper. The
    // sampler may not yet have seen a process admitted by that decoder.
    session.pre_scoped = cfg!(windows);
    session
}

fn attach<C: Collector>(dir: io::Result<PathBuf>, factory: impl FnOnce() -> C) -> Session<C> {
    let lease = dir.and_then(|dir| Lease::claim(&dir)).unwrap_or_else(|e| {
        eprintln!("deep disabled: {e}");
        None
    });
    let client = lease.as_ref().map(|_| factory());
    let mut session = Session::with_client(client);
    session.lease = lease;
    session
}

/// A schema-1 recording, supplied by the caller. No paths are opened here.
pub struct Replay<R>(R);

impl<R: BufRead> Replay<R> {
    pub fn new(reader: R) -> Self {
        Self(reader)
    }
}

impl<R: BufRead> Collector for Replay<R> {
    fn start(&mut self, _: &Observation) -> io::Result<()> {
        Ok(())
    }

    fn poll(&mut self, _: &Observation) -> io::Result<Option<Event>> {
        self.read_event()
    }
    fn poll_record(&mut self, _: &Observation) -> io::Result<Option<Record>> {
        self.read_record()
    }
    fn stop(&mut self) {}
}

impl<R: BufRead> Replay<R> {
    fn read_event(&mut self) -> io::Result<Option<Event>> {
        self.read_record()?.map(Record::into_event).transpose()
    }

    fn read_record(&mut self) -> io::Result<Option<Record>> {
        use std::io::Read;
        let mut line = Vec::new();
        let n = self
            .0
            .by_ref()
            .take(MAX_RECORD as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if n == 0 {
            return Ok(None);
        }
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid deep record");
        if n > MAX_RECORD {
            return Err(invalid());
        }
        let v: serde_json::Value = serde_json::from_slice(&line).map_err(|_| invalid())?;
        let field = |key: &str| {
            v[key]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(invalid)
        };
        if v["schema"].as_u64() != Some(super::SCHEMA.into()) {
            return Err(invalid());
        }
        field("run_id")?;
        chrono::DateTime::parse_from_rfc3339(field("ts")?).map_err(|_| invalid())?;
        let kind = field("type")?;
        if kind == "deep_loss" {
            return Ok(Some(Record::Loss(Loss {
                dropped_events: v["dropped_events"].as_u64().ok_or_else(invalid)?,
                lost_buffers: v["lost_buffers"].as_u64().ok_or_else(invalid)?,
            })));
        }
        let pid = v["pid"]
            .as_u64()
            .and_then(|p| u32::try_from(p).ok())
            .filter(|p| *p != 0)
            .ok_or_else(invalid)?;
        Ok(Some(Record::Event(match kind {
            "file" => Event::File {
                pid,
                op: field("op")?.into(),
                path: field("path")?.into(),
            },
            "net" => Event::Net {
                pid,
                proto: field("proto")?.into(),
                remote: field("remote")?.into(),
            },
            _ => return Err(invalid()),
        })))
    }
}

/// One entry in an ETW recording. For classic TCP/IP records, `id` is the
/// opcode. Loss counts are trace-wide snapshots measured since trace start.
#[cfg(windows)]
pub enum EtwRecord<'a> {
    Provider {
        provider: u128,
        id: u16,
        version: u8,
        pid: u32,
        width: usize,
        data: &'a [u8],
    },
    Loss {
        events_lost: u32,
        realtime_buffers_lost: u32,
    },
    EndSample,
}

#[cfg(test)]
mod tests {
    use super::super::{ObservedProc, log::ActionLog, write_events};
    use super::*;
    use std::cell::Cell;
    const RECORDS: &str = include_str!("../../tests/fixtures/deep/actions.jsonl");

    pub(super) fn tree() -> Observation {
        Observation {
            run_id: "current".into(),
            processes: vec![ObservedProc {
                pid: 42,
                ppid: 1,
                command: "fixture".into(),
            }],
        }
    }

    #[test]
    fn replay_counts_both_kinds_of_loss_once_per_sample() {
        let recording = concat!(
            r#"{"schema":1,"ts":"2026-01-01T00:00:00Z","run_id":"etw","type":"deep_loss","dropped_events":4,"lost_buffers":1}"#,
            "\n",
            r#"{"schema":1,"ts":"2026-01-01T00:00:00Z","run_id":"etw","type":"deep_loss","dropped_events":0,"lost_buffers":2}"#,
            "\n",
        );
        let mut session = Session::new(Replay::new(recording.as_bytes()));
        let events = session.poll(&tree());
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "deep_loss");
        assert_eq!(
            events[0].fields,
            [
                ("dropped_events".into(), FieldValue::U64(4)),
                ("lost_buffers".into(), FieldValue::U64(3)),
                ("total_dropped_events".into(), FieldValue::U64(4)),
                ("total_lost_buffers".into(), FieldValue::U64(3)),
            ]
        );
        assert!(session.poll(&tree()).is_empty());
    }

    #[test]
    fn one_shot_replay_through_action_log() {
        let dir = std::env::temp_dir().join(format!(
            "deep-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let status = || Command::Status.at(&dir).unwrap();
        let run = || attach(Ok(dir.clone()), || Replay::new(RECORDS.as_bytes()));
        assert_eq!(status(), "deep: off");
        assert!(run().poll(&tree()).is_empty());
        assert!(!dir.exists());
        Command::Start.at(&dir).unwrap();
        assert!(status().contains("armed"));
        Command::Stop.at(&dir).unwrap();
        assert!(run().poll(&tree()).is_empty());
        Command::Start.at(&dir).unwrap();
        let mut session = run();
        assert_eq!(status(), "deep: running");
        assert!(run().poll(&tree()).is_empty());
        let events = session.poll(&tree());
        assert_eq!(
            events,
            [
                ExtensionEvent::file_event(42, "write", "src/lib.rs"),
                ExtensionEvent::net_event(42, "tcp", "[2001:db8::1]:443")
            ]
        );
        assert!(session.poll(&tree()).is_empty());
        let path = dir.join("actions.jsonl");
        let mut log = ActionLog::create(&path, &tree().run_id).unwrap();
        write_events(&mut log, events).unwrap();
        drop(log);
        let log = fs::read_to_string(&path).unwrap();
        for (line, kind) in log.lines().zip(["file", "net"]) {
            let action: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(action["schema"], 1);
            assert_eq!(action["run_id"], "current");
            assert_eq!(action["type"], kind);
            assert_eq!(action["pid"], 42);
            assert!(action["ts"].as_str().unwrap().ends_with('Z'));
        }
        assert!(log.lines().count() >= 2);
        drop(session);
        assert_eq!(status(), "deep: off");
        assert!(run().poll(&tree()).is_empty());
        Command::Start.at(&dir).unwrap();
        let mut session = run();
        Command::Stop.at(&dir).unwrap();
        assert!(session.poll(&tree()).is_empty());
        assert_eq!(status(), "deep: off");
        File::create(dir.join("running")).unwrap();
        assert_eq!(status(), "deep: off");
        assert!(run().poll(&tree()).is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn helper_lifecycle_records_terminal_state_and_cleans_up_once() {
        struct Fake<'a> {
            calls: &'a Cell<(usize, usize, usize)>,
            refusal: Option<(io::ErrorKind, &'static str)>,
            crash: bool,
        }
        impl Collector for Fake<'_> {
            fn start(&mut self, _: &Observation) -> io::Result<()> {
                let (s, p, c) = self.calls.get();
                self.calls.set((s + 1, p, c));
                if let Some((kind, reason)) = self.refusal {
                    return Err(io::Error::new(kind, reason));
                }
                Ok(())
            }
            fn poll(&mut self, _: &Observation) -> io::Result<Option<Event>> {
                let (s, p, c) = self.calls.get();
                self.calls.set((s, p + 1, c));
                if p == 0 {
                    return Ok(None);
                }
                assert!(!self.crash, "collector crash");
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"))
            }
            fn stop(&mut self) {
                let (s, p, c) = self.calls.get();
                self.calls.set((s, p, c + 1));
            }
        }
        use io::ErrorKind::{PermissionDenied, Unsupported};
        for (refusal, crash, state, reason) in [
            (
                Some((PermissionDenied, "CAP_BPF unavailable")),
                false,
                "refused",
                "CAP_BPF unavailable",
            ),
            (
                Some((Unsupported, "unsupported kernel")),
                false,
                "refused",
                "unsupported kernel",
            ),
            (
                Some((PermissionDenied, "ETW needs admin")),
                false,
                "refused",
                "ETW needs admin",
            ),
            (None, false, "lost", "pipe closed"),
            (None, true, "lost", "collector panic"),
        ] {
            let calls = Cell::default();
            let mut session = Session::new(Fake {
                calls: &calls,
                refusal,
                crash,
            });
            if refusal.is_none() {
                assert!(session.poll(&tree()).is_empty());
                assert_eq!(calls.get(), (1, 1, 0));
            }
            assert_eq!(
                session.poll(&tree()),
                [ExtensionEvent {
                    kind: "deep_state".into(),
                    fields: vec![
                        ("state".into(), super::super::FieldValue::Str(state.into())),
                        (
                            "reason".into(),
                            super::super::FieldValue::Str(reason.into())
                        )
                    ],
                }]
            );
            assert_eq!(calls.get().2, 1);
            assert!(session.poll(&tree()).is_empty());
            session.stop();
            drop(session);
            assert_eq!(calls.get(), (1, if refusal.is_some() { 0 } else { 2 }, 1));
        }
        for explicit in [true, false] {
            let calls = Cell::default();
            let mut session = Session::new(Fake {
                calls: &calls,
                refusal: None,
                crash: false,
            });
            assert!(session.poll(&tree()).is_empty());
            if explicit {
                session.stop();
                session.stop();
                assert_eq!(calls.get().2, 1);
            }
            drop(session);
            assert_eq!(calls.get(), (1, 1, 1));
        }
    }
    #[test]
    fn bounded_replay_rejects_bad_input() {
        let line = RECORDS.lines().next().unwrap();
        for bad in [
            line.replace("schema\":1", "schema\":2"),
            line.replace("42", "4294967296"),
            line.replace("file", "start"),
            line.replace("path", "other"),
            " ".repeat(MAX_RECORD + 1) + line,
            "{".into(),
        ] {
            assert!(Replay::new(bad.as_bytes()).poll(&tree()).is_err());
        }
        let many = (line.to_owned() + "\n").repeat(BATCH + 1);
        let mut session = Session::new(Replay::new(many.as_bytes()));
        assert_eq!(session.poll(&tree()).len(), BATCH);
        assert_eq!(session.poll(&tree()).len(), 1);
    }
}
