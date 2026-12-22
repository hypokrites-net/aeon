// SPDX-License-Identifier: BSD-3-Clause
use aeon::*;
use std::time::Duration;

fn process(parent: Pid, name: &str, user: u64) -> ProcessSample {
    ProcessSample {
        parent: Some(parent),
        start: 1,
        entry: recognize(name, &[]),
        cpu: Some(CpuTicks { user, system: 10 }),
        resident_bytes: Some(50),
        ..Default::default()
    }
}

fn at<const N: usize>(seconds: u64, rows: [(Pid, ProcessSample); N]) -> Snapshot {
    Snapshot {
        monotonic: Duration::from_secs(seconds),
        process_ticks_per_second: 100,
        host: HostSample {
            total: Some(800 * seconds),
            non_idle: Some(300 * seconds),
            logical_cpus: 8,
        },
        processes: rows.into(),
        boot: 9,
    }
}

fn id(pid: Pid) -> Lifetime {
    Lifetime {
        boot: 9,
        pid,
        start: 1,
    }
}

#[test]
fn exact_names_and_launcher_positions() {
    use Agent::*;
    for (image, agent) in [
        ("bin/claude", ClaudeCode),
        (r"bin\CODEX.EXE", Codex),
        ("grok.exe", Grok),
        ("agy", GeminiAg),
        ("gemini", GeminiCli),
    ] {
        assert_eq!(recognize(image, &["codex"]), Some(Entry::Native(agent)));
    }
    for (script, agent) in [
        ("node_modules/@anthropic-ai/claude-code/cli.js", ClaudeCode),
        (r"lib\@openai\codex\bin\codex.js", Codex),
        ("@google/gemini-cli/dist/index.js", GeminiCli),
    ] {
        assert_eq!(
            recognize("node.exe", &[script]),
            Some(Entry::Launcher(agent))
        );
        assert_eq!(
            recognize("node", &["--", script]),
            Some(Entry::Launcher(agent))
        );
        assert_eq!(recognize("node", &["app.js", script]), None);
        assert_eq!(recognize("node", &["-e", script]), None);
        assert_eq!(recognize("sh", &[script]), None);
    }
    for name in [
        "codex-helper",
        "claude.exe.bak",
        "grok/build",
        "node",
        "bash",
    ] {
        assert_eq!(recognize(name, &["gemini"]), None);
    }
    assert_eq!(recognize("node", &["fake@openai/codex/bin/codex.js"]), None);
}

#[test]
fn nested_replay_counts_nearest_tree_once() {
    let replay = |t: u64| {
        let mut child = process(5, "rustc", 30 + t * 120);
        child.cpu.as_mut().unwrap().system += t * 30;
        at(
            t,
            [
                (1, child),
                (5, process(4, "codex", 80 + t * 50)),
                (4, process(3, "sh", 10 + t * 20)),
                (3, process(0, "claude", 20 + t * 40)),
                (2, process(0, "service", 900)),
            ],
        )
    };
    let mut reducer = Reducer::default();
    let first = reducer.reduce(replay(1));
    assert_eq!(first.trees[&id(5)].1.cores, None);
    assert_eq!(first.host_busy, None);
    let frame = reducer.reduce(replay(3));
    assert_eq!(frame.trees.len(), 2);
    let outer = &frame.trees[&id(3)].1;
    let inner = &frame.trees[&id(5)].1;
    assert_eq!(outer.members, [id(3), id(4)]);
    assert_eq!(inner.members, [id(1), id(5)]);
    assert_eq!(outer.cores, Some(0.6));
    assert_eq!(
        inner.cpu_ticks,
        Metric {
            value: Some(400),
            known: 2
        }
    );
    assert_eq!(inner.cores, Some(2.0));
    assert_eq!(inner.host_share, Some(0.25));
    assert_eq!(frame.host_busy, Some(0.375));
}

#[test]
fn reuse_with_larger_counters_and_denied_fields() {
    let mut reducer = Reducer::default();
    let replay = |t: u64| {
        let mut child = process(1, "sh", 100 * t);
        child.start = t.min(2);
        child.resident_bytes = None;
        let mut root = process(0, "agy", 10 * t);
        if t == 3 {
            root.open_resources = Some(0);
        }
        at(t, [(1, root), (2, child)])
    };
    reducer.reduce(replay(1));
    let frame = reducer.reduce(replay(2));
    let tree = &frame.trees[&id(1)].1;
    assert_eq!(
        tree.cpu_ticks,
        Metric {
            value: Some(10),
            known: 1
        }
    );
    assert_eq!(
        tree.resident_bytes,
        Metric {
            value: Some(50),
            known: 1
        }
    );
    assert_eq!(
        tree.open_resources,
        Metric {
            value: None,
            known: 0
        }
    );
    assert_eq!(tree.sockets.value, None);
    let frame = reducer.reduce(replay(3));
    let tree = &frame.trees[&id(1)].1;
    assert_eq!(
        tree.open_resources,
        Metric {
            value: Some(0),
            known: 1
        }
    );
    assert_eq!(tree.cores, Some(1.1));
}

#[test]
fn shim_collapses_but_nested_native_is_independent() {
    let mut shim = process(0, "node", 0);
    shim.entry = recognize("node", &["@openai/codex/bin/codex.js"]);
    let mut reducer = Reducer::default();
    let frame = reducer.reduce(at(
        1,
        [
            (1, shim),
            (2, process(1, "codex", 1)),
            (3, process(2, "codex", 2)),
        ],
    ));
    assert_eq!(frame.trees[&id(1)].1.members, [id(1), id(2)]);
    assert_eq!(frame.trees[&id(3)].1.members, [id(3)]);
    let frame = reducer.reduce(at(2, [(2, process(1, "codex", 3))]));
    assert_eq!(frame.trees[&id(1)].1.members, [id(2)]);
}

#[test]
fn stale_parent_cycle_and_orphan_do_not_steal_children() {
    let mut reducer = Reducer::default();
    reducer.reduce(at(
        1,
        [(1, process(0, "grok", 0)), (2, process(1, "sh", 0))],
    ));
    let mut replacement = process(0, "agy", 0);
    replacement.start = 2;
    let frame = reducer.reduce(at(
        2,
        [
            (1, replacement),
            (2, process(1, "sh", 1)),
            (3, process(1, "cc", 2)),
            (4, process(5, "claude", 1)),
            (5, process(4, "sh", 1)),
            (6, process(99, "cc", 1)),
        ],
    ));
    assert_eq!(frame.trees.len(), 3);
    assert_eq!(frame.trees[&id(1)].1.members, [id(2)]);
    assert_eq!(frame.trees[&id(4)].1.members, [id(4)]);
    let frame = reducer.reduce(at(3, [(2, process(1, "sh", 2))]));
    assert_eq!(frame.trees[&id(1)].1.cores, Some(0.01));
    assert!(reducer.reduce(at(4, [])).trees.is_empty());
}

#[test]
fn broken_intervals_are_unknown() {
    let mut reducer = Reducer::default();
    let replay = |t, user| at(t, [(1, process(0, "gemini", user))]);
    reducer.reduce(replay(1, 10));
    let mut denied = replay(2, 20);
    denied.processes.get_mut(&1).unwrap().cpu = None;
    let mut reboot = replay(5, 40);
    reboot.boot += 1;
    for sample in [denied, replay(3, 30), replay(4, 29), replay(4, 35), reboot] {
        let frame = reducer.reduce(sample);
        assert_eq!(frame.trees.values().next().unwrap().1.cores, None);
    }
}

#[test]
fn inherited_socket_referenced_once_per_tree() {
    let with_socket = |parent, name| {
        let mut row = process(parent, name, 1);
        row.sockets = Some(vec![SocketRow {
            id: Some(42),
            protocol: Protocol::Udp,
            local: "[::1]:1234".parse().unwrap(),
            remote: None,
            state: None,
        }]);
        row
    };
    let frame = Reducer::default().reduce(at(
        1,
        [
            (1, with_socket(0, "grok")),
            (2, with_socket(1, "claude")),
            (3, with_socket(1, "sh")),
        ],
    ));
    assert_eq!(frame.sockets.len(), 1);
    assert!(frame.sockets[0].shared_across_roots);
    assert_eq!(frame.sockets[0].owners.len(), 3);
    for (_, tree) in frame.trees.values() {
        assert_eq!(tree.sockets.value, Some([0].into()));
        assert_eq!(tree.sockets.known, tree.members.len());
    }
}
