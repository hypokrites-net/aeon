// SPDX-License-Identifier: BSD-3-Clause
mod common;
use aeon::windows::*;
use aeon::{CpuTicks, Pid, Protocol, Reducer, Snapshot};
use common::id;
use std::collections::BTreeMap;
use std::io;
use std::time::Duration;

struct Memory {
    processes: Vec<Process>,
    /// The start of the first process in the second list, when it is another.
    later: Option<u64>,
    host: Option<SystemTimes>,
    tables: BTreeMap<Table, Vec<OwnerRow>>,
}

fn read<T>(value: Option<T>) -> io::Result<T> {
    value.ok_or(io::ErrorKind::PermissionDenied.into())
}

impl WindowsSource for Memory {
    fn processes(&self) -> io::Result<Vec<Process>> {
        read((!self.processes.is_empty()).then(|| self.processes.clone()))
    }
    fn starts(&self) -> io::Result<BTreeMap<Pid, u64>> {
        let mut starts: BTreeMap<_, _> = self.processes.iter().map(|p| (p.pid, p.start)).collect();
        if let Some(later) = self.later {
            starts.insert(1, later);
        }
        Ok(starts)
    }
    fn system_times(&self) -> io::Result<SystemTimes> {
        read(self.host)
    }
    fn owners(&self, table: Table) -> io::Result<Vec<OwnerRow>> {
        read(self.tables.get(&table).cloned())
    }
}

impl Memory {
    fn new(images: Vec<&'static str>) -> Self {
        let process = |(pid, image): (Pid, &str)| Process {
            pid,
            parent: pid - 1,
            image: image.into(),
            command: (image == "node.exe").then(|| aeon::Command {
                argv: vec!["--".into(), r"lib\@openai\codex\bin\codex.js".into()],
                ..Default::default()
            }),
            start: 10,
            cpu: CpuTicks {
                user: 500_000,
                system: 200_000,
            },
            memory: 12 * 1024,
            handles: 3,
            ..Default::default()
        };
        Self {
            processes: (1..).zip(images).map(process).collect(),
            later: None,
            host: None,
            tables: BTreeMap::new(),
        }
    }
    fn sample(&self, seconds: u64) -> Snapshot {
        collect(self, 42, Duration::from_secs(seconds), 2).unwrap()
    }
}

#[test]
fn a_cli_that_runs_as_its_search_tool_is_no_agent() {
    let mut m = Memory::new(vec!["claude.exe", "claude.exe", "claude.exe"]);
    for (p, image) in m.processes.iter_mut().zip([r"C:\x\claude.exe", "rg"]) {
        p.command = Some(aeon::Command {
            image: image.into(),
            ..Default::default()
        });
    }
    let found = collect(&m, 1, Duration::ZERO, 1).unwrap();
    let processes = found.processes;
    let agents: Vec<_> = processes.values().map(|p| p.entry.is_some()).collect();
    // Without a command line the name is all there is.
    assert_eq!(agents, [true, false, true]);
}

#[test]
fn matches_linux_nested_roots() {
    let mut m = Memory::new(vec!["node.exe", "CODEX.EXE", "claude.exe", "sh.exe"]);
    let mut reducer = Reducer::default();
    for table in [Table::Tcp4, Table::Tcp6, Table::Udp4, Table::Udp6] {
        m.tables.insert(table, Vec::new());
    }
    m.host = Some(SystemTimes {
        idle: 90,
        kernel: 90,
        user: 10,
    });
    reducer.reduce(m.sample(1));
    m.host = Some(SystemTimes {
        idle: 190,
        kernel: 230,
        user: 70,
    });
    for p in &mut m.processes {
        p.cpu = CpuTicks {
            user: 2_500_000,
            system: 3_200_000,
        };
    }
    let sample = m.sample(2);
    let cpu = sample.processes[&4].cpu.unwrap();
    assert_eq!((cpu.user, cpu.system), (2_500_000, 3_200_000));
    common::check_nested(reducer.reduce(sample), 10_000_000);
}

#[test]
fn creation_change_breaks_deltas_and_mid_poll_reuse_is_skipped() {
    let mut m = Memory::new(vec!["codex.exe"]);
    let mut reducer = Reducer::default();
    reducer.reduce(m.sample(1));
    m.processes[0].start += 1 << 32;
    m.processes[0].cpu.user += 100;
    let frame = reducer.reduce(m.sample(2));
    let (root, (_, tree)) = frame.trees.first_key_value().unwrap();
    assert_eq!(root.start, 10 + (1 << 32));
    assert_eq!(tree.cores, None);
    m.later = Some(10);
    let sample = m.sample(3);
    assert!(sample.processes.is_empty());
}

#[test]
fn what_cannot_be_read_remains_unknown() {
    assert!(collect(&Memory::new(vec![]), 42, Duration::ZERO, 2).is_err());
    let sample = Memory::new(vec!["codex.exe"]).sample(1);
    assert_eq!(sample.host.total, None);
    let frame = Reducer::default().reduce(sample);
    let tree = &frame.trees[&id(1)].1;
    assert_eq!(tree.resident_bytes.value, Some(12 * 1024));
    assert_eq!(tree.sockets.value, None);
}

fn network() -> Memory {
    let mut m = Memory::new(vec!["codex.exe", "claude.exe"]);
    for (table, ip, peer) in [
        (Table::Tcp4, "127.0.0.1", Some("192.0.2.1")),
        (Table::Tcp6, "::1", Some("2001:db8::2")),
        (Table::Udp4, "127.0.0.1", None),
        (Table::Udp6, "::1", None),
    ] {
        let row = OwnerRow {
            pid: 1,
            id: (table == Table::Tcp6).then_some(42),
            local: Endpoint {
                ip: ip.parse().unwrap(),
                scope: 0,
                port: 0xabcd_901f,
            },
            tcp: peer.map(|addr| {
                (
                    Endpoint {
                        ip: addr.parse().unwrap(),
                        scope: 0,
                        port: 0xbb01,
                    },
                    5,
                )
            }),
        };
        let rows = m.tables.entry(table).or_default();
        rows.push(row);
        if table == Table::Tcp6 {
            rows.push(OwnerRow { pid: 2, ..row });
        }
    }
    m
}

#[test]
fn ports_and_shared_ownership() {
    let frame = Reducer::default().reduce(network().sample(1));
    assert_eq!(frame.sockets.len(), 4);
    assert_eq!(frame.trees[&id(1)].1.sockets.known, 1);
    assert_eq!(frame.trees[&id(2)].1.open_resources.value, Some(3));
    for (protocol, local, remote) in [
        (Protocol::Tcp, "127.0.0.1:8080", Some("192.0.2.1:443")),
        (Protocol::Tcp, "[::1]:8080", Some("[2001:db8::2]:443")),
        (Protocol::Udp, "127.0.0.1:8080", None),
        (Protocol::Udp, "[::1]:8080", None),
    ] {
        let socket = frame
            .sockets
            .iter()
            .find(|s| s.row.protocol == protocol && s.row.local == local.parse().unwrap())
            .unwrap();
        assert_eq!(socket.row.remote, remote.map(|s| s.parse().unwrap()));
        assert_eq!(socket.row.state.as_deref(), remote.map(|_| "5"));
        if socket.row.id == Some(42) {
            assert_eq!(socket.owners, [id(1), id(2)].into());
            assert!(socket.shared_across_roots);
        }
    }
    assert_eq!(
        frame.trees[&id(2)].1.sockets.value.as_ref().unwrap().len(),
        1
    );
}

#[test]
fn missing_table_keeps_partial_rows_and_distinct_binds() {
    let mut m = network();
    m.tables.remove(&Table::Tcp6);
    let udp = m.tables.get_mut(&Table::Udp4).unwrap();
    udp.push(udp[0]);
    let frame = Reducer::default().reduce(m.sample(1));
    let partial = &frame.trees[&id(1)].1.sockets;
    assert_eq!(partial.known, 0);
    assert_eq!(partial.value.as_ref().unwrap().len(), 4);
    assert_eq!(frame.trees[&id(2)].1.sockets.value, None);
}

#[test]
fn scoped_listener_ignores_peer_and_invalid_rows_reduce_coverage() {
    let mut m = network();
    let rows = m.tables.get_mut(&Table::Tcp6).unwrap();
    rows.truncate(1);
    rows[0].local.scope = 7;
    rows[0].local.ip = "fe80::1".parse().unwrap();
    rows[0].tcp.as_mut().unwrap().1 = 2;
    rows.push(OwnerRow {
        pid: 2,
        tcp: None,
        ..rows[0]
    });
    let snapshot = m.sample(1);
    let listener = snapshot.processes[&1]
        .sockets
        .as_ref()
        .unwrap()
        .iter()
        .find(|s| s.id == Some(42))
        .unwrap();
    assert_eq!(listener.local, "[fe80::1%7]:8080".parse().unwrap());
    assert_eq!(listener.remote, None);
    assert!(snapshot.processes[&2].sockets_incomplete);
    assert_eq!(snapshot.processes[&2].sockets, None);
}

#[test]
fn thread_counts_reach_the_process_rows() {
    let mut m = Memory::new(vec!["claude.exe", "sh.exe"]);
    (m.processes[0].runnable, m.processes[0].threads) = (true, 18);
    m.processes[1].threads = 1;
    let sample = m.sample(1);
    assert_eq!(sample.processes[&1].threads, Some(18));
    assert_eq!(sample.processes[&1].runnable, Some(true));
    let frame = Reducer::default().reduce(sample);
    let (_, tree) = frame.trees.values().next().unwrap();
    let threads: Vec<_> = tree
        .processes
        .iter()
        .map(|p| (p.id.pid, p.threads))
        .collect();
    assert_eq!(threads, [(1, Some(18)), (2, Some(1))]);
}
