// SPDX-License-Identifier: BSD-3-Clause
use aeon::linux::{ProcSource, collect};
use aeon::{Lifetime, Protocol, Reducer, Snapshot};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::io;
use std::time::Duration;

#[derive(Default)]
struct Proc {
    files: BTreeMap<String, String>,
    links: BTreeMap<String, String>,
    dirs: BTreeMap<String, Vec<String>>,
    first_stat: Cell<Option<String>>,
}

fn get<T: Clone>(map: &BTreeMap<String, T>, path: &str) -> io::Result<T> {
    map.get(path)
        .cloned()
        .ok_or(io::ErrorKind::PermissionDenied.into())
}

impl ProcSource for Proc {
    fn list(&self, path: &str) -> io::Result<Vec<String>> {
        get(&self.dirs, path)
    }
    fn read(&self, path: &str) -> io::Result<String> {
        let content = get(&self.files, path)?;
        if path == "1/stat"
            && let Some(first) = self.first_stat.take()
        {
            return Ok(first);
        }
        Ok(content)
    }
    fn link(&self, path: &str) -> io::Result<String> {
        get(&self.links, path)
    }
}

fn stat(pid: u32, parent: u32, start: u64, user: u64, system: u64) -> String {
    format!(
        "{pid} (weird ) name) S {parent} 1 1 0 -1 0 0 0 0 0 {user} {system} 987 654 20 0 1 0 {start} 4096"
    )
}

impl Proc {
    fn file(&mut self, path: &str, content: &str) {
        self.files.insert(path.into(), content.into());
    }
    fn add(&mut self, pid: u32, parent: u32, exe: &str) {
        self.dirs
            .entry(String::new())
            .or_default()
            .push(pid.to_string());
        self.links
            .insert(format!("{pid}/exe"), format!("/bin/{exe}"));
        self.file(&format!("{pid}/stat"), &stat(pid, parent, 10, 5, 2));
        self.file(&format!("{pid}/status"), "Name: x\nVmRSS:\t12 kB\n");
    }
    fn fds(&mut self, pid: u32, links: &[&str]) {
        let dir = format!("{pid}/fd");
        self.dirs.insert(
            dir.clone(),
            (0..links.len()).map(|i| i.to_string()).collect(),
        );
        for (fd, link) in links.iter().enumerate() {
            if !link.is_empty() {
                self.links.insert(format!("{dir}/{fd}"), link.to_string());
            }
        }
    }
    fn sample(&self, seconds: u64) -> Snapshot {
        collect(self, 42, Duration::from_secs(seconds), 100).unwrap()
    }
}

mod common;
use common::id;
#[test]
fn nested_roots_split_live_gauges_and_deltas() {
    let mut p = Proc::default();
    p.add(1, 0, "node");
    p.file(
        "1/cmdline",
        "node\0--\0/lib/@openai/codex/bin/codex.js\0prompt\0",
    );
    p.add(2, 1, "codex");
    p.add(3, 2, "claude");
    p.add(4, 3, "sh");
    for pid in 1..=4 {
        p.fds(pid, &["/tmp/a", "pipe:[1]", "pipe:[2]"]);
    }
    p.file("stat", "cpu 10 0 0 80 10 0 0 0 0 0\ncpu0 1\ncpu1 1");
    let mut reducer = Reducer::default();
    reducer.reduce(p.sample(1));
    p.file("stat", "cpu 70 0 10 160 30 10 10 10 50 0\ncpu0 1\ncpu1 1");
    for pid in 1..=4 {
        p.file(&format!("{pid}/stat"), &stat(pid, pid - 1, 10, 25, 32));
    }
    let snapshot = p.sample(2);
    let cpu = snapshot.processes[&4].cpu.unwrap();
    assert_eq!((cpu.user, cpu.system), (25, 32));
    let frame = reducer.reduce(snapshot);
    common::check_nested(frame, 100);
}

#[test]
fn a_cli_that_runs_as_its_search_tool_is_no_agent() {
    let mut p = Proc::default();
    p.add(1, 0, "claude");
    p.file("1/cmdline", "claude\0-p\0hi\0");
    p.add(2, 1, "claude");
    p.file("2/cmdline", "rg\0--ant-search-server\0");
    // Without a command line the name is all there is.
    p.add(3, 0, "claude");
    let processes = p.sample(1).processes;
    let agents: Vec<_> = processes.values().map(|p| p.entry.is_some()).collect();
    assert_eq!(agents, [true, false, true]);
}

#[test]
fn reused_pid_breaks_delta_even_if_counters_grew() {
    let mut p = Proc::default();
    p.add(1, 0, "codex");
    let mut reducer = Reducer::default();
    reducer.reduce(p.sample(1));
    p.file("1/stat", &stat(1, 0, 20, 100, 50));
    let frame = reducer.reduce(p.sample(2));
    let tree = &frame.trees[&Lifetime { start: 20, ..id(1) }].1;
    assert_eq!(tree.cpu_ticks.known, 0);
    assert_eq!(tree.cores, None);
}

#[test]
fn unstable_or_missing_identity_is_skipped() {
    let mut p = Proc::default();
    p.add(1, 0, "codex");
    p.add(2, 1, "sh");
    p.files.remove("2/stat");
    p.first_stat.set(Some(stat(1, 0, 999, 1, 1)));
    let sample = p.sample(1);
    assert!(sample.processes.is_empty());
}

fn network() -> Proc {
    let mut p = Proc::default();
    p.add(1, 0, "codex");
    p.add(2, 0, "claude");
    p.fds(
        1,
        &[
            "socket:[41]",
            "socket:[42]",
            "socket:[43]",
            "socket:[44]",
            "socket:[42]",
            "/tmp/a",
            "pipe:[8]",
            "anon_inode:[eventpoll]",
        ],
    );
    p.fds(2, &["socket:[42]"]);
    let (v4, v6, peer) = if cfg!(target_endian = "little") {
        (
            "0100007F",
            "00000000000000000000000001000000",
            "B80D0120000000000000000002000000",
        )
    } else {
        (
            "7F000001",
            "00000000000000000000000000000001",
            "20010DB8000000000000000000000002",
        )
    };
    for (table, local, remote, state, inode) in [
        ("tcp", v4, v4, "01", 41),
        ("tcp6", v6, peer, "01", 42),
        ("udp", v4, "00000000", "07", 43),
        ("udp6", v6, peer, "01", 44),
    ] {
        let port = if inode == 43 { "0000" } else { "01BB" };
        let header = "sl local_address rem_address st tx_queue rx_queue tr tm->when retrnsmt uid timeout inode";
        let queues = "00000000:00000000 00:00000000 00000000";
        let row = format!("0: {local}:1F90 {remote}:{port} {state} {queues} 1000 0 {inode} 2");
        p.file(&format!("net/{table}"), &format!("{header}\n{row}"));
    }
    p
}

#[test]
fn four_tables_decode_ports_and_preserve_shared_owners() {
    let sample = network().sample(1);
    let frame = Reducer::default().reduce(sample);
    assert_eq!(frame.trees[&id(1)].1.open_resources.value, Some(8));
    assert_eq!(frame.sockets.len(), 4);
    let socket = |inode| {
        frame
            .sockets
            .iter()
            .find(|s| s.row.id == Some(inode))
            .unwrap()
    };
    let shared = socket(42);
    assert_eq!(shared.owners, [id(1), id(2)].into());
    assert!(shared.shared_across_roots);
    assert_eq!(shared.row.protocol, Protocol::Tcp);
    assert_eq!(shared.row.state.as_deref(), Some("01"));
    assert_eq!(socket(41).row.local, "127.0.0.1:8080".parse().unwrap());
    assert_eq!(socket(43).row.remote, None);
    assert_eq!(socket(44).row.protocol, Protocol::Udp);
    for inode in [42, 44] {
        assert_eq!(socket(inode).row.local, "[::1]:8080".parse().unwrap());
        assert_eq!(
            socket(inode).row.remote,
            Some("[2001:db8::2]:443".parse().unwrap())
        );
    }
}

#[test]
fn denied_reads_are_distinct_from_observed_empty() {
    let mut p = Proc::default();
    assert!(collect(&p, 42, Duration::ZERO, 100).is_err());
    p.add(1, 0, "codex");
    p.files.remove("1/status");
    p.add(2, 0, "claude");
    p.fds(2, &[]);
    p.add(3, 0, "grok");
    p.fds(3, &[""]);
    p.file("3/status", "VmRSS: 18446744073709551615 kB");
    let sample = p.sample(1);
    assert_eq!(sample.host.total, None);
    assert!(sample.processes[&3].sockets_incomplete);
    let frame = Reducer::default().reduce(sample);
    let tree = |pid| &frame.trees[&id(pid)].1;
    assert_eq!(tree(1).resident_bytes.value, None);
    assert_eq!(tree(1).open_resources.value, None);
    assert_eq!(tree(1).sockets.value, None);
    assert_eq!(tree(2).open_resources.value, Some(0));
    assert_eq!(tree(2).sockets.value, Some(Default::default()));
    assert_eq!(tree(3).resident_bytes.value, None);
    assert_eq!(tree(3).open_resources.value, Some(1));
    assert_eq!(tree(3).sockets.value, None);
}

#[test]
fn unreadable_table_keeps_visible_rows_with_partial_coverage() {
    let mut p = network();
    p.files.remove("net/tcp6");
    let frame = Reducer::default().reduce(p.sample(1));
    let partial = &frame.trees[&id(1)].1.sockets;
    assert_eq!(partial.value.as_ref().unwrap().len(), 3);
    assert_eq!(partial.known, 0);
    assert_eq!(frame.trees[&id(2)].1.sockets.value, None);
}
