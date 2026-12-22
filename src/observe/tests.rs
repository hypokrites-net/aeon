// SPDX-License-Identifier: BSD-3-Clause
//! Recorded and synthetic events only: nothing here starts a process or
//! opens a socket.
use super::*;
use crate::{Command, ProcessSample};
use std::sync::mpsc::{self, SyncSender};

fn codex(pid: u32) -> Observed {
    Observed {
        pid,
        parent: Some(1),
        image: "codex.exe".into(),
        argv: vec![
            "exec".into(),
            "-m".into(),
            "gpt-6.3-astra".into(),
            "T1454 go".into(),
        ],
        cwd: None,
        title: None,
    }
}

fn feed() -> (SyncSender<Event>, Arc<AtomicBool>, Collector) {
    let (tx, rx) = mpsc::sync_channel(64);
    let lost = Arc::new(AtomicBool::new(false));
    let feed = Feed {
        name: "ETW",
        events: rx,
        lost: lost.clone(),
        guard: None,
    };
    (tx, lost, Collector::new(Ok(feed), "admin"))
}

fn snapshot(observed: &[Observed]) -> Snapshot {
    let mut s = Snapshot::default();
    for o in observed {
        s.processes.insert(
            o.pid,
            ProcessSample {
                parent: o.parent,
                command: Some(Command {
                    image: o.image.clone(),
                    argv: o.argv.clone(),
                    cwd: o.cwd.clone(),
                    title: o.title.clone(),
                }),
                ..Default::default()
            },
        );
    }
    s
}

#[test]
fn a_200ms_child_is_recorded_from_its_start_event() {
    let (tx, _, mut c) = feed();
    c.tick(Some(&Snapshot::default()));
    // Start and exit both land between two ticks.
    tx.send(Event::Start(Some(codex(40)))).unwrap();
    tx.send(Event::Exit(40)).unwrap();
    let found = c.tick(None);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].agent, "Codex");
    assert_eq!(found[0].task.as_deref(), Some("T1454"));
    assert!(c.instances().is_empty());
    assert_eq!(c.status(), "Events on (ETW)");
}

#[test]
fn unprivileged_scans_every_tick_and_says_so() {
    let mut c = Collector::new(Err(io::ErrorKind::PermissionDenied.into()), "admin");
    assert_eq!(c.status(), "Events off (needs admin): scanning every 2s");
    assert!(!c.events_on());
    assert_eq!(c.tick(Some(&snapshot(&[codex(7)]))).len(), 1);
    // Still there: nothing new. Gone from the scan: gone from the view.
    assert!(c.tick(Some(&snapshot(&[codex(7)]))).is_empty());
    assert_eq!(c.instances().len(), 1);
    c.tick(Some(&snapshot(&[])));
    assert!(c.instances().is_empty());
    let linux = Collector::new(
        Err(io::ErrorKind::PermissionDenied.into()),
        "root or CAP_NET_ADMIN",
    );
    assert_eq!(
        linux.status(),
        "Events off (needs root or CAP_NET_ADMIN): scanning every 2s"
    );
}

#[test]
fn a_sweep_knows_the_run_above_a_child_with_a_lower_pid() {
    let run = Observed {
        pid: 90,
        image: "aeon".into(),
        argv: ["run", "--agent", "Codex-Sol", "--task", "T77001::App", "--"]
            .map(str::to_owned)
            .to_vec(),
        ..codex(90)
    };
    let child = Observed {
        parent: Some(90),
        ..codex(12)
    };
    let mut c = Collector::new(Err(io::ErrorKind::PermissionDenied.into()), "admin");
    let found = c.tick(Some(&snapshot(&[child, run])));
    let got: Vec<_> = found
        .iter()
        .map(|i| (i.pid, i.agent.as_str(), i.task.as_deref()))
        .collect();
    assert_eq!(got, [(12, "Codex-Sol", Some("T77001"))]);
}

#[test]
fn start_up_sweep_once_then_events_only() {
    let (tx, _, mut c) = feed();
    assert_eq!(c.tick(Some(&snapshot(&[codex(5)]))).len(), 1);
    // With events on, later snapshots are not swept.
    assert!(c.tick(Some(&snapshot(&[codex(5), codex(6)]))).is_empty());
    tx.send(Event::Start(Some(codex(6)))).unwrap();
    assert_eq!(c.tick(None)[0].pid, 6);
}

#[test]
fn lost_events_rescan() {
    let (_tx, lost, mut c) = feed();
    c.tick(Some(&Snapshot::default()));
    lost.store(true, Ordering::Release);
    assert_eq!(c.tick(Some(&snapshot(&[codex(9)]))).len(), 1);
    assert_eq!(c.status(), "Events dropped: rescanning");
    c.tick(None);
    assert_eq!(c.status(), "Events on (ETW)");
}

#[test]
fn a_closed_feed_falls_back_to_scanning() {
    let (tx, _, mut c) = feed();
    drop(tx);
    c.tick(None);
    assert!(!c.events_on());
    assert_eq!(c.status(), "Events off (needs admin): scanning every 2s");
}

#[test]
fn recognised_agents_are_recorded_and_unknown_hosts_skipped() {
    let home = std::env::temp_dir().join(format!("aeon-observe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let mut book = crate::agents::registry::Book::open(&home).unwrap();
    let mut c = Collector::new(Err(io::ErrorKind::PermissionDenied.into()), "admin");
    let mut found = c.tick(Some(&snapshot(&[codex(3)])));
    found.push(Instance {
        pid: 4,
        agent: "Unknown-Agent".into(),
        ..Default::default()
    });
    assert!(record(&mut book, &found).unwrap());
    let entry = &book.agents["Codex"];
    assert!(entry.last_seen.is_some());
    assert!(entry.evidence.iter().any(|e| e == "pid 3 task T1454"));
    assert!(!book.agents.contains_key("Unknown-Agent"));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_new_recognised_agent_enters_as_discovered_with_its_classified_host() {
    use crate::agents::registry::{Book, Source};
    let home = std::env::temp_dir().join(format!("aeon-discover-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let mut book = Book::open(&home).unwrap();
    book.agents.clear();
    let found = [Instance {
        pid: 5,
        agent: "GLM-OR".into(),
        client: "aider".into(),
        model: Some("z-ai/glm".into()),
        evidence: vec!["model z-ai/glm".into()],
        ..Default::default()
    }];
    assert!(record(&mut book, &found).unwrap());
    let e = &book.agents["GLM-OR"];
    assert_eq!(e.source, Source::Discovered);
    assert_eq!(e.host, "openrouter");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn the_collector_feeds_the_instance_store_and_exits_clear_live() {
    let dir = std::env::temp_dir().join(format!("aeon-obs-store-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut st = crate::instances::Store::open(&dir).unwrap();
    let (tx, _, mut c) = feed();
    c.tick(Some(&Snapshot::default()));
    let mut seen = codex(40);
    seen.cwd = Some("C:/wt".into());
    tx.send(Event::Start(Some(seen))).unwrap();
    let found = c.tick(None);
    store(&mut c, &found, &mut st, "t1").unwrap();
    assert_eq!(st.live().unwrap()[0].task.as_deref(), Some("T1454"));
    tx.send(Event::Exit(40)).unwrap();
    let found = c.tick(None);
    store(&mut c, &found, &mut st, "t2").unwrap();
    assert!(st.live().unwrap().is_empty());
    drop(st);
    let st = crate::instances::Store::open(&dir).unwrap();
    assert_eq!(st.agents().unwrap()[0].name, "Codex");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn proc_connector_messages() {
    use netlink::{PROC_EVENT_EXEC, PROC_EVENT_EXIT, Proc, message};
    let mut buf = message(PROC_EVENT_EXEC, 12, 10);
    buf.extend(message(PROC_EVENT_EXIT, 11, 10)); // a thread leaving
    buf.extend(message(PROC_EVENT_EXIT, 10, 10));
    buf.extend(message(0x1, 10, 10)); // fork: ignored
    assert_eq!(netlink::parse(&buf), [Proc::Exec(10), Proc::Exit(10)]);
    let mut overrun = message(PROC_EVENT_EXEC, 1, 1);
    overrun[4..6].copy_from_slice(&4u16.to_ne_bytes());
    assert_eq!(netlink::parse(&overrun), [Proc::Lost]);
    assert!(netlink::parse(&buf[..20]).is_empty());
    assert_eq!(netlink::listen(7).len(), 40);
    assert!(netlink::can_listen("Name:\tx\nCapEff:\t0000000000001000\n"));
    assert!(!netlink::can_listen("CapEff:\t0000000000000000\n"));
}

#[test]
fn bpf_helper_licence_labels_match() {
    let source = include_str!("../../linux-deep/deep.bpf.c");
    assert_eq!(
        source.lines().next(),
        Some("// SPDX-License-Identifier: BSD-3-Clause OR GPL-2.0")
    );
    assert!(source.contains("SEC(\"license\") = \"Dual BSD/GPL\";"));
}
