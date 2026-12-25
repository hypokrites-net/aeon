// SPDX-License-Identifier: BSD-3-Clause
//! The sampler never waits on a pipe. Only the child owns ETW handles.
use super::{BATCH, Collector, Event, MAX_RECORD, Observation, Replay};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    thread,
};
mod decode;
mod native;

const MAX_PIDS: usize = 4096;
const ADMIN: &str = "ETW needs admin";

#[derive(Default)]
pub(super) struct Native {
    scope: Option<SyncSender<Vec<u32>>>,
    events: Option<Receiver<io::Result<Event>>>,
    last: Vec<u32>,
}

impl Collector for Native {
    fn start(&mut self, _: &Observation) -> io::Result<()> {
        native::check_admin()?;
        let (tx, rx) = mpsc::sync_channel(BATCH * 4);
        let (scope, updates) = mpsc::sync_channel(2);
        thread::Builder::new().spawn(move || {
            if let Err(e) = client(updates, &tx) {
                let _ = tx.try_send(Err(e));
            }
        })?;
        self.scope = Some(scope);
        self.events = Some(rx);
        Ok(())
    }
    fn poll(&mut self, tree: &Observation) -> io::Result<Option<Event>> {
        if tree.processes.len() > MAX_PIDS {
            return Err(io::Error::other("ETW tree too large"));
        }
        if self
            .last
            .iter()
            .copied()
            .ne(tree.processes.iter().map(|p| p.pid))
        {
            self.last = tree.processes.iter().map(|p| p.pid).collect();
            self.scope
                .as_ref()
                .unwrap()
                .try_send(self.last.clone())
                .map_err(|_| io::Error::other("ETW helper unavailable"))?;
        }
        match self.events.as_ref().unwrap().try_recv() {
            Ok(event) => event.map(Some),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(io::Error::other("ETW helper disconnected")),
        }
    }
    fn stop(&mut self) {
        *self = Self::default();
    }
}

fn client(updates: Receiver<Vec<u32>>, tx: &SyncSender<io::Result<Event>>) -> io::Result<()> {
    // Ctrl+C belongs to the wrapper. Let stdin EOF drive orderly ETW teardown.
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
    let mut child = Command::new(std::env::current_exe()?)
        .arg("--internal-etw-helper")
        .creation_flags(CREATE_NEW_PROCESS_GROUP)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    // Dropping the session closes the updates channel and thus child stdin,
    // even when the trace is idle and the reader is blocked.
    thread::Builder::new().spawn(move || -> io::Result<()> {
        for pids in updates {
            input.write_all(&(pids.len() as u32).to_le_bytes())?;
            for pid in pids {
                input.write_all(&pid.to_le_bytes())?;
            }
        }
        Ok(())
    })?;
    let output = BufReader::new(child.stdout.take().unwrap());
    let result = forward(output, tx);
    // Even malformed output must let the controller close stdin and reap
    // the child. The sampler never waits on this worker.
    if let Err(error) = result {
        let _ = tx.send(Err(error));
    }
    child.wait()?;
    Ok(())
}

fn forward(mut output: impl BufRead, tx: &SyncSender<io::Result<Event>>) -> io::Result<()> {
    // A single '!' before any JSON reports denial inside the child.
    if output.fill_buf()?.first() == Some(&b'!') {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, ADMIN));
    }
    let mut records = Replay::new(output);
    let mut warned = false;
    while let Some(event) = records.read_event()? {
        match tx.try_send(Ok(event)) {
            Ok(()) => warned = false,
            Err(mpsc::TrySendError::Disconnected(_)) => break,
            Err(mpsc::TrySendError::Full(_)) => {
                if !warned {
                    eprintln!("deep: gap in ETW events (queue full)");
                    warned = true;
                }
            }
        }
    }
    Ok(())
}

/// Whether this process has administrator rights: what the trace needs.
pub fn elevated() -> bool {
    native::check_admin().is_ok()
}

/// The collector's system-wide feed. Each start is read (argv, cwd,
/// title) by a worker as soon as it arrives, never in the ETW callback.
pub fn system_events() -> io::Result<crate::observe::Feed> {
    use std::sync::{Arc, atomic::AtomicBool};
    let (raw, events) = mpsc::sync_channel(4096);
    let (tx, rx) = mpsc::sync_channel(4096);
    let lost = Arc::new(AtomicBool::new(false));
    let counters = Arc::<crate::observe::admin::Counters>::default();
    let (session, [network, disk]) = native::system(native::Sink {
        tx: raw,
        lost: lost.clone(),
        bytes: counters.clone(),
    })?;
    let flag = lost.clone();
    thread::Builder::new()
        .name("etw-observe".into())
        .spawn(move || {
            for found in events {
                match tx.try_send(observe(found, crate::run::windows::observed)) {
                    Ok(()) => {}
                    Err(mpsc::TrySendError::Full(_)) => {
                        flag.store(true, std::sync::atomic::Ordering::Release)
                    }
                    Err(mpsc::TrySendError::Disconnected(_)) => break,
                }
            }
        })?;
    Ok(crate::observe::Feed {
        name: "ETW",
        events: rx,
        lost,
        guard: Some(Box::new(session)),
        reads: Some(crate::observe::admin::Reads {
            counters,
            network,
            disk,
        }),
    })
}

/// What the helper of admin mode reads, and the session that is stopped
/// when the second part is dropped: starts and ends as numbers, and the
/// bytes. No command line is read here, and nothing of where a process
/// connects to.
pub fn helper_events() -> io::Result<(crate::observe::helper::Reading, Box<dyn Send>)> {
    use crate::observe::helper::{Reading, Seen};
    use std::sync::{Arc, atomic::AtomicBool};
    let (raw, events) = mpsc::sync_channel(4096);
    let (tx, rx) = mpsc::sync_channel(4096);
    let lost = Arc::new(AtomicBool::new(false));
    let counters = Arc::<crate::observe::admin::Counters>::default();
    let (session, [network, disk]) = native::helper(native::Sink {
        tx: raw,
        lost: lost.clone(),
        bytes: counters.clone(),
    })?;
    let flag = lost.clone();
    thread::Builder::new()
        .name("etw-helper".into())
        .spawn(move || {
            for found in events {
                let seen = match found {
                    decode::System::Start { pid, parent } => Seen::Start { pid, parent },
                    decode::System::Exit(pid) => Seen::Exit(pid),
                    decode::System::Connect { .. } => continue,
                };
                match tx.try_send(seen) {
                    Ok(()) => {}
                    Err(mpsc::TrySendError::Full(_)) => {
                        flag.store(true, std::sync::atomic::Ordering::Release)
                    }
                    Err(mpsc::TrySendError::Disconnected(_)) => break,
                }
            }
        })?;
    let reading = Reading {
        events: rx,
        lost,
        counters,
        network,
        disk,
    };
    Ok((reading, Box::new(session)))
}

/// A start that the helper of admin mode told of, as an observer event:
/// what the process is, this process reads itself, with its own rights.
pub fn started(pid: u32, parent: u32) -> crate::Event {
    let start = decode::System::Start { pid, parent };
    observe(start, crate::run::windows::observed)
}

/// A decoded system event as an observer event; `read` looks the pid up.
fn observe(
    found: decode::System,
    read: impl Fn(u32, u32) -> Option<crate::Observed>,
) -> crate::Event {
    match found {
        decode::System::Start { pid, parent } => {
            read(pid, parent).map_or(crate::Event::Start(None), |p| crate::Event::Start(Some(p)))
        }
        decode::System::Exit(pid) => crate::Event::Exit(pid),
        decode::System::Connect { pid, remote } => crate::Event::Connect { pid, remote },
    }
}

fn read_scope(input: &mut impl Read) -> io::Result<Vec<u32>> {
    let mut word = [0; 4];
    input.read_exact(&mut word)?;
    let n = u32::from_le_bytes(word) as usize;
    if n > MAX_PIDS {
        return Err(io::Error::other("invalid ETW scope"));
    }
    (0..n)
        .map(|_| {
            input.read_exact(&mut word)?;
            Ok(u32::from_le_bytes(word))
        })
        .collect()
}

fn record(event: Event) -> Option<String> {
    use serde_json::json;
    let mut row = match event {
        Event::File { pid, op, path } => json!({"type":"file","pid":pid,"op":op,"path":path}),
        Event::Net { pid, proto, remote } => {
            json!({"type":"net","pid":pid,"proto":proto,"remote":remote})
        }
        // Kernel-Process only invalidates file mappings here; the sampler
        // already reports process turnover on Windows.
        Event::Process { .. } => return None,
    };
    row["schema"] = super::super::SCHEMA.into();
    row["ts"] = super::super::log::timestamp(std::time::SystemTime::now()).into();
    row["run_id"] = "etw".into();
    let line = row.to_string();
    (line.len() < MAX_RECORD).then_some(line)
}

/// Internal child entry point. Only bounded PID lists cross the control pipe.
pub fn helper() -> io::Result<()> {
    match run_trace() {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => io::stdout().write_all(b"!"),
        result => result,
    }
}

fn run_trace() -> io::Result<()> {
    native::check_admin()?;
    let mut input = io::stdin().lock();
    let first = read_scope(&mut input)?;
    drop(input);
    let (tx, rx) = mpsc::sync_channel(2);
    thread::Builder::new().spawn(move || {
        let mut input = io::stdin().lock();
        while let Ok(scope) = read_scope(&mut input) {
            if tx.send(scope).is_err() {
                break;
            }
        }
    })?;
    native::trace(first, rx)
}
#[cfg(test)]
mod tests;

#[test]
fn child_denial_is_distinct_from_eof() {
    let (tx, _rx) = mpsc::sync_channel(1);
    let error = forward(&b"!"[..], &tx).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(error.to_string(), ADMIN);
    forward(&b""[..], &tx).unwrap();
}
