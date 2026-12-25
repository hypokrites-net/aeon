// SPDX-License-Identifier: BSD-3-Clause
//! The processes of a run as its log tells them.
use super::child::{RunRequest, argv_of, browser_process, command_line};
use super::events::{EventCollector, ExtensionEvent, Observation, ObservedProc, extension_fields};
use super::{grace, host, log};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

pub(super) struct LiveProc {
    pub pid: u32,
    pub ppid: u32,
    /// When it started, in the OS's own count (see `condition::Proc`).
    pub started: Option<u64>,
    pub command: String,
}

pub(super) struct Sample {
    pub live: Vec<LiveProc>,
    pub cpu_ms: u64,
    pub peak_memory: u64,
    pub io_bytes: u64,
}

pub(super) struct Track {
    pub command: String,
    pub ppid: u32,
    pub started: Option<u64>,
    /// It is a browser or opens one ([`browser_process`]).
    pub browser: bool,
}

impl Track {
    pub fn new(command: &str, ppid: u32, started: Option<u64>) -> Self {
        Self {
            command: command.to_owned(),
            ppid,
            started,
            browser: browser_process(command),
        }
    }
}

pub(super) enum ChangeKind {
    Start,
    Exit,
}

pub(super) struct ProcChange {
    pub kind: ChangeKind,
    pub pid: u32,
    pub ppid: u32,
    pub started: Option<u64>,
    pub command: String,
    pub exit_code: Option<i32>,
}

pub(super) struct Book<'a> {
    pub tree: &'a mut host::Tree,
    pub seen: &'a mut BTreeMap<u32, Track>,
    pub actions: &'a mut log::ActionLog,
    pub hooks: &'a mut dyn EventCollector,
    pub run_id: &'a str,
    pub root_code: Option<i32>,
}

pub(super) fn settle(book: &mut Book<'_>) -> io::Result<()> {
    let root = book.tree.root();
    if book.seen.keys().any(|pid| *pid != root) {
        let _ = book.tree.graceful();
        let asked = Instant::now();
        while asked.elapsed() < grace() && book.seen.keys().any(|pid| *pid != root) {
            thread::sleep(Duration::from_millis(50));
            observe(book)?;
        }
        let _ = book.tree.kill();
        thread::sleep(Duration::from_millis(50));
        observe(book)?;
    }
    if book.seen.contains_key(&root) {
        let ppid = book.seen.get(&root).map(|track| track.ppid).unwrap_or(0);
        let started = book.seen.get(&root).and_then(|track| track.started);
        let command = book
            .seen
            .get(&root)
            .map(|track| track.command.clone())
            .unwrap_or_default();
        write_change(
            book.actions,
            &ProcChange {
                kind: ChangeKind::Exit,
                pid: root,
                ppid,
                started,
                command,
                exit_code: book.root_code,
            },
        )?;
        book.seen.remove(&root);
    }
    Ok(())
}

pub(super) fn observe(book: &mut Book<'_>) -> io::Result<()> {
    let sample = book.tree.sample()?;
    book.actions.cpu_ms = book.actions.cpu_ms.max(sample.cpu_ms);
    book.actions.peak_memory = book.actions.peak_memory.max(sample.peak_memory);
    book.actions.io_bytes = book.actions.io_bytes.max(sample.io_bytes);
    let changes = sync(
        book.seen,
        &sample.live,
        book.tree.root(),
        book.root_code,
        &book.tree.exits(),
    );
    for change in &changes {
        write_change(book.actions, change)?;
    }
    let observation = Observation {
        run_id: book.run_id.to_string(),
        processes: sample
            .live
            .iter()
            .map(|proc| ObservedProc {
                pid: proc.pid,
                ppid: proc.ppid,
                command: proc.command.clone(),
            })
            .collect(),
    };
    write_events(book.actions, book.hooks.poll(&observation))
}

pub(super) fn write_events(
    actions: &mut log::ActionLog,
    events: Vec<ExtensionEvent>,
) -> io::Result<()> {
    for event in events {
        if let Some(fields) = extension_fields(&event) {
            actions.line(&event.kind, &fields)?;
        }
    }
    Ok(())
}

pub(super) fn sync(
    seen: &mut BTreeMap<u32, Track>,
    live: &[LiveProc],
    root: u32,
    root_code: Option<i32>,
    exits: &BTreeMap<u32, i32>,
) -> Vec<ProcChange> {
    let mut live_ids = BTreeSet::new();
    let mut changes = Vec::new();
    for proc in live {
        live_ids.insert(proc.pid);
        let reused = |prev: &Track| {
            let starts = prev.started.zip(proc.started);
            starts.is_some_and(|(was, is)| was != is)
        };
        // The number of one that left, taken by another between two samples.
        if seen.get(&proc.pid).is_some_and(reused)
            && let Some(prev) = seen.remove(&proc.pid)
        {
            changes.push(ProcChange {
                kind: ChangeKind::Exit,
                pid: proc.pid,
                ppid: prev.ppid,
                started: prev.started,
                command: prev.command,
                exit_code: None,
            });
        }
        if let Some(prev) = seen.get_mut(&proc.pid) {
            prev.started = prev.started.or(proc.started);
            if prev.command.is_empty() && !proc.command.is_empty() {
                prev.command.clone_from(&proc.command);
                prev.browser = browser_process(&proc.command);
            }
            if prev.ppid == 0 && proc.ppid != 0 {
                prev.ppid = proc.ppid;
            }
            continue;
        }
        seen.insert(proc.pid, Track::new(&proc.command, proc.ppid, proc.started));
        changes.push(ProcChange {
            kind: ChangeKind::Start,
            pid: proc.pid,
            ppid: proc.ppid,
            started: proc.started,
            command: proc.command.clone(),
            exit_code: None,
        });
    }
    let gone: Vec<u32> = seen
        .keys()
        .copied()
        .filter(|pid| !live_ids.contains(pid))
        .collect();
    for pid in gone {
        let Some(track) = seen.remove(&pid) else {
            continue;
        };
        let exit_code = if pid == root {
            root_code.or_else(|| exits.get(&pid).copied())
        } else {
            exits.get(&pid).copied()
        };
        changes.push(ProcChange {
            kind: ChangeKind::Exit,
            pid,
            ppid: track.ppid,
            started: track.started,
            command: track.command,
            exit_code,
        });
    }
    changes
}

pub(super) fn write_change(actions: &mut log::ActionLog, change: &ProcChange) -> io::Result<()> {
    let kind = match change.kind {
        ChangeKind::Start => "proc_start",
        ChangeKind::Exit => "proc_exit",
    };
    let mut fields = vec![
        log::field_u64("pid", u64::from(change.pid)),
        log::field_u64("ppid", u64::from(change.ppid)),
        log::field_str(
            "command",
            &log::bound_command(&crate::secrets::blank(&change.command)),
        ),
    ];
    if let Some(started) = change.started {
        fields.push(log::field_u64("started", started));
    }
    if matches!(change.kind, ChangeKind::Exit) {
        fields.push(match change.exit_code {
            Some(code) => log::field_i64("exit_code", i64::from(code)),
            None => "\"exit_code\":null".to_string(),
        });
    }
    actions.line(kind, &log::join_fields(&fields))
}

pub(super) fn write_start(
    actions: &mut log::ActionLog,
    req: &RunRequest,
    cwd: &Path,
    containment: &str,
    control: u64,
) -> io::Result<()> {
    let argv = argv_of(req);
    let fields = log::join_fields(&[
        log::field_str("agent", &req.agent),
        log::field_str("role", req.limits.role),
        log::field_str("size", req.limits.size),
        log::field_str("task", &req.task),
        log::field_str("command", &command_line(req)),
        log::field_strings("argv", &argv),
        log::field_str("cwd", &cwd.to_string_lossy()),
        log::field_strings(
            "error_patterns",
            &log::resolve_patterns(&req.error_patterns),
        ),
        log::field_str("containment", containment),
        log::field_u64("control", control),
        wrapper_fields(),
    ]);
    if req.limits.probation {
        actions.line("start", &format!(r#"{fields},"probation":true"#))
    } else {
        actions.line("start", &fields)
    }
}

/// The first row of an `aeon run` that goes on with a run after its sleep:
/// what carries it now, by what it is asked, and the command it goes on with.
/// The run keeps its one start.
pub(super) fn write_woken(
    actions: &mut log::ActionLog,
    req: &RunRequest,
    containment: &str,
    control: u64,
    woken: &super::hibernate::Woken,
) -> io::Result<()> {
    let fields = log::join_fields(&[
        log::field_str("command", &command_line(req)),
        log::field_strings("argv", &argv_of(req)),
        log::field_str("containment", containment),
        log::field_u64("control", control),
        log::field_str("tool", &woken.tool),
        log::field_str("session", &woken.session),
        log::field_u64("slept_ms", woken.slept_ms),
        log::field_u64("used_ms", woken.used_ms),
        wrapper_fields(),
    ]);
    actions.line("woken", &fields)?;
    actions.goes_on();
    Ok(())
}

/// This `aeon run` itself, so a later look can tell whether it still lives.
pub(super) fn wrapper_fields() -> String {
    let pid = std::process::id();
    let mut wrapper = log::field_u64("pid", u64::from(pid));
    if let Some(started) = host::started(pid) {
        wrapper = log::join_fields(&[wrapper, log::field_u64("started", started)]);
    }
    let boot = log::field_str("boot", &host::boot_id());
    format!("\"wrapper\":{{{wrapper}}},{boot}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::child::{Input, tests::req};

    fn live(pid: u32, ppid: u32, command: &str) -> LiveProc {
        LiveProc {
            pid,
            ppid,
            started: Some(u64::from(pid)),
            command: command.to_string(),
        }
    }

    #[test]
    fn sync_records_every_start_and_exit() {
        let mut seen = BTreeMap::new();
        let exits = BTreeMap::new();
        let started = sync(&mut seen, &[live(1, 9, "root")], 1, None, &exits);
        assert_eq!(started.len(), 1);
        assert!(matches!(started[0].kind, ChangeKind::Start));
        assert_eq!(started[0].command, "root");

        let child = sync(
            &mut seen,
            &[
                live(1, 9, "root"),
                live(2, 1, "child a"),
                live(3, 1, "child b"),
            ],
            1,
            None,
            &exits,
        );
        assert_eq!(child.len(), 2);
        assert!(child.iter().any(|change| change.pid == 2));
        assert!(child.iter().any(|change| change.pid == 3));

        let mut exits = BTreeMap::new();
        exits.insert(2, 0);
        let ended = sync(&mut seen, &[], 1, Some(3), &exits);
        assert_eq!(ended.len(), 3);
        let root = ended.iter().find(|change| change.pid == 1).unwrap();
        assert!(matches!(root.kind, ChangeKind::Exit));
        assert_eq!(root.exit_code, Some(3));
        let child_a = ended.iter().find(|change| change.pid == 2).unwrap();
        assert_eq!(child_a.exit_code, Some(0));
        assert!(seen.is_empty());

        let again = sync(&mut seen, &[], 1, Some(3), &exits);
        assert!(again.is_empty());
    }

    #[test]
    fn a_number_taken_by_another_process_is_an_exit_and_a_start() {
        let mut seen = BTreeMap::new();
        let exits = BTreeMap::new();
        sync(
            &mut seen,
            &[live(1, 9, "root"), live(2, 1, "old")],
            1,
            None,
            &exits,
        );
        let mut other = live(2, 1, "new");
        other.started = Some(77);
        let changes = sync(&mut seen, &[live(1, 9, "root"), other], 1, None, &exits);
        let told: Vec<_> = changes
            .iter()
            .map(|c| {
                (
                    matches!(c.kind, ChangeKind::Start),
                    c.command.as_str(),
                    c.started,
                )
            })
            .collect();
        assert_eq!(told, [(false, "old", Some(2)), (true, "new", Some(77))]);
    }

    #[test]
    fn a_run_log_says_which_process_is_which() {
        let dir = crate::scratch::test_dir("ident");
        let mut actions = log::ActionLog::create(&dir.join("actions.jsonl"), "r").unwrap();
        write_start(&mut actions, &req(Input::Null), Path::new("."), "none", 1).unwrap();
        let change = ProcChange {
            kind: ChangeKind::Start,
            pid: 5,
            ppid: 4,
            started: Some(6),
            command: "c".into(),
            exit_code: None,
        };
        write_change(&mut actions, &change).unwrap();
        drop(actions);
        let text = std::fs::read_to_string(dir.join("actions.jsonl")).unwrap();
        let rows: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let own = std::process::id();
        assert_eq!(rows[0]["wrapper"]["pid"], own);
        assert_eq!(rows[0]["wrapper"]["started"], host::started(own).unwrap());
        assert_eq!(rows[0]["boot"], host::boot_id());
        assert_eq!(rows[1]["started"], 6);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
