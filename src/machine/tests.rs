// SPDX-License-Identifier: BSD-3-Clause
//! All with made-up readings: no counter of this computer is read here.
use super::collect::{Collector, wait};
use super::grade::{Letter, interval, report};
use super::lineage::Seen;
use super::load::{AdapterCount, DiskCount, MemoryNow, Meter, Program, Sample};
use super::rules::{self, Finding, judge};
use super::stretch::{self, Gather, Stretch, Tally};
use super::work::{Known, Role, Tool, role, tool};
use super::*;
use crate::{Agent, Command, CpuTicks, Entry, HostSample};
use chrono::{DateTime, TimeDelta, Utc};
use std::{collections::BTreeMap, time::Duration};

const SECOND: Duration = Duration::from_secs(1);

fn time(text: &str) -> DateTime<Utc> {
    text.parse().unwrap()
}

/// A tree of an agent that works on a build.
fn tree(cores: f64) -> Tree {
    Tree {
        agent: "Claude".into(),
        pid: 10,
        working: true,
        kind: Some(Kind::Build),
        builds: 1,
        used: Use {
            cores: Some(cores),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Five seconds in which an agent built and nothing was short, on ten cores.
fn quiet() -> Load {
    Load {
        seconds: 5.,
        cores: 10,
        processor: Some(0.5),
        waiting: Some(0),
        memory: Memory {
            used: Some(50),
            total: Some(100),
            promised: Some(50),
            limit: Some(100),
            fill: Some(0.5),
            paged_out: Some(0.),
            paged_in: Some(0.),
        },
        disks: vec![Disk {
            name: "disk 0".into(),
            solid: Some(true),
            busy: Some(0.1),
            queue: Some(0.1),
            wait_ms: Some(0.2),
            read: Some(1e6),
            written: Some(1e6),
        }],
        adapters: vec![Adapter {
            name: "Ethernet".into(),
            up: true,
            speed: Some(1e9),
            received: Some(1e3),
            sent: Some(1e3),
        }],
        segments: Some((1000., 0.)),
        trees: vec![tree(4.)],
        agents: Use {
            cores: Some(4.),
            memory: Some(20),
            promised: Some(30),
            read: Some(1e6),
            written: Some(1e6),
            waiting: Some(0),
        },
        others: Use {
            cores: Some(1.),
            memory: Some(5),
            promised: Some(10),
            read: Some(1e3),
            written: Some(1e3),
            waiting: Some(0),
        },
        working: true,
        kind: Some(Kind::Build),
        builds: 1,
        ..Default::default()
    }
}

fn short(load: &Load, of: Resource) -> Option<bool> {
    judge(load)[of as usize].map(|f| f.short)
}

fn with(change: impl FnOnce(&mut Load)) -> Load {
    let mut load = quiet();
    change(&mut load);
    load
}

// The rules.

#[test]
fn every_limit_stands_once_with_its_reason_and_in_the_hosts_manual() {
    for (i, r) in RULES.iter().enumerate() {
        assert!(r.reason.len() > 5 && r.limit > 0., "{}", r.name);
        assert!(RULES[..i].iter().all(|o| o.key != r.key), "{}", r.name);
        assert!(RULES[..i].iter().all(|o| o.name != r.name), "{}", r.name);
        assert_eq!(rules::limit(r.key), r.limit);
    }
    let manual = include_str!("../../docs/manual/hosts.md").replace("\r\n", "\n");
    for row in table().lines() {
        assert!(manual.contains(row), "hosts manual lacks\n{row}");
    }
}

#[test]
fn nothing_is_short_on_a_quiet_computer() {
    assert_eq!(judge(&quiet()), [Some(Finding::default()); 4]);
}

#[test]
fn the_processor_is_short_when_full_and_an_agent_waits_for_it() {
    let is = |busy, own, all, pressure| {
        let load = with(|l| {
            l.processor = busy;
            l.agents.waiting = own;
            l.waiting = all;
            l.pressure.processor = pressure;
        });
        short(&load, Resource::Processor)
    };
    assert_eq!(is(Some(0.9), Some(1), Some(1), None), Some(true));
    assert_eq!(is(Some(0.89), Some(9), Some(9), None), Some(false));
    // Only another program's threads wait.
    assert_eq!(is(Some(1.), Some(0), Some(9), None), Some(false));
    // Linux: the measured share goes before the look at one moment.
    assert_eq!(is(Some(1.), None, Some(0), Some(0.1)), Some(true));
    assert_eq!(is(Some(1.), None, Some(9), Some(0.09)), Some(false));
    assert_eq!(is(Some(1.), None, Some(1), None), Some(true));
    assert_eq!(is(Some(1.), None, Some(0), None), Some(false));
    // Not read is not "no".
    assert_eq!(is(None, Some(9), Some(9), None), None);
    assert_eq!(is(Some(1.), None, None, None), None);
}

#[test]
fn memory_is_short_near_its_limit_or_when_it_goes_to_disk_and_back() {
    let is = |fill, out, back, pressure| {
        let load = with(|l| {
            l.memory.fill = fill;
            l.memory.paged_out = out;
            l.memory.paged_in = back;
            l.pressure.memory = pressure;
        });
        short(&load, Resource::Memory)
    };
    assert_eq!(is(Some(0.9), None, None, None), Some(false), "above 90%");
    assert_eq!(is(Some(0.901), None, None, None), Some(true));
    assert_eq!(is(Some(0.5), Some(1e6), Some(1e6), None), Some(true));
    assert_eq!(is(Some(0.5), Some(1e6), Some(9e5), None), Some(false));
    assert_eq!(is(Some(0.5), Some(9e5), Some(1e8), None), Some(false));
    assert_eq!(is(Some(0.5), None, None, Some(0.1)), Some(true));
    assert_eq!(is(Some(0.5), None, None, Some(0.09)), Some(false));
    assert_eq!(is(None, Some(1e6), Some(1e6), None), Some(true));
    assert_eq!(is(None, Some(1e6), None, None), None);
    assert_eq!(is(None, None, None, None), None);
}

#[test]
fn a_disk_is_short_when_it_answers_slowly_for_its_kind() {
    let is = |solid, busy, wait| {
        let load = with(|l| {
            l.disks[0].solid = solid;
            l.disks[0].busy = busy;
            l.disks[0].wait_ms = wait;
        });
        short(&load, Resource::Disk)
    };
    assert_eq!(is(Some(true), Some(0.5), Some(10.)), Some(true));
    assert_eq!(is(Some(true), Some(0.5), Some(9.9)), Some(false));
    assert_eq!(is(Some(true), Some(0.49), Some(500.)), Some(false));
    // Turning takes its time; one of unknown kind gets the same patience.
    for kind in [Some(false), None] {
        assert_eq!(is(kind, Some(1.), Some(29.)), Some(false));
        assert_eq!(is(kind, Some(1.), Some(30.)), Some(true));
    }
    assert_eq!(is(Some(true), Some(1.), None), Some(false));
    assert_eq!(is(Some(true), None, Some(50.)), None);
    assert_eq!(short(&with(|l| l.disks.clear()), Resource::Disk), None);
}

/// A slow disk, changed in one point.
fn slow(change: impl FnOnce(&mut Load)) -> Option<bool> {
    let load = with(|l| {
        l.disks[0].busy = Some(1.);
        l.disks[0].wait_ms = Some(50.);
        change(l);
    });
    short(&load, Resource::Disk)
}

#[test]
fn a_slow_disk_counts_only_when_agents_wait_for_it() {
    assert_eq!(slow(|_| ()), Some(true));
    let own =
        |read, written| slow(|l| (l.agents.read, l.agents.written) = (Some(read), Some(written)));
    assert_eq!(own(5e4, 5e4), Some(true));
    assert_eq!(own(5e4, 4e4), Some(false), "the agents hardly use it");
    let pressed = |p| slow(|l| l.pressure.disk = Some(p));
    assert_eq!(pressed(0.1), Some(true));
    assert_eq!(pressed(0.09), Some(false), "written in the background");
    // One of two is enough.
    let more = |l: &mut Load| l.disks.insert(0, quiet().disks[0].clone());
    assert_eq!(slow(more), Some(true));
}

#[test]
fn a_disk_that_serves_as_memory_is_memorys_fault() {
    let paging = |l: &mut Load| {
        l.memory.paged_out = Some(2e6);
        l.memory.paged_in = Some(2e6);
    };
    assert_eq!(slow(paging), Some(false));
    // Promised memory alone does not make a disk slow.
    assert_eq!(slow(|l| l.memory.fill = Some(0.95)), Some(true));
}

/// An agent that waits for its provider, changed in one point.
fn waits(change: impl FnOnce(&mut Load)) -> Option<bool> {
    let load = with(|l| {
        l.trees[0].kind = Some(Kind::Chat);
        l.trees[0].used.cores = Some(0.05);
        change(l);
    });
    short(&load, Resource::Network)
}

#[test]
fn the_network_is_short_only_by_the_computers_own_side() {
    assert_eq!(waits(|_| ()), Some(false), "a slow provider");
    // Bytes against a speed in bits.
    let full = |bytes| waits(|l| l.adapters[0].received = Some(bytes));
    assert_eq!(full(0.9e9 / 8.), Some(true));
    assert_eq!(full(0.89e9 / 8.), Some(false));
    assert_eq!(waits(|l| l.adapters[0].sent = Some(1e9 / 8.)), Some(true));
    let lost = |sent, again| waits(|l| l.segments = Some((sent, again)));
    assert_eq!(lost(1000., 50.), Some(true));
    assert_eq!(lost(1000., 49.), Some(false));
    assert_eq!(lost(9., 9.), Some(false), "nobody answers there");
    assert_eq!(lost(200., 10.), Some(true));
    assert_eq!(waits(|l| l.adapters[0].up = false), Some(true));
}

#[test]
fn the_network_holds_nobody_up_who_does_not_wait_for_it() {
    let away = |l: &mut Load| l.adapters[0].up = false;
    assert_eq!(
        short(&with(away), Resource::Network),
        Some(false),
        "a build"
    );
    let busy = |l: &mut Load| {
        away(l);
        l.trees[0].used.cores = Some(0.1);
    };
    assert_eq!(waits(busy), Some(false), "an agent with work of its own");
    let idle = |l: &mut Load| {
        away(l);
        l.trees[0].working = false;
    };
    assert_eq!(waits(idle), Some(false));
    // A build that hardly uses the processor waits for something else.
    let build = |l: &mut Load| {
        away(l);
        l.trees[0].kind = Some(Kind::Build);
    };
    assert_eq!(waits(build), Some(false));
    assert_eq!(waits(|l| l.adapters.clear()), None);
    let unknown = |l: &mut Load| {
        l.adapters[0].speed = None;
        l.segments = None;
    };
    assert_eq!(waits(unknown), None);
}

#[test]
fn the_greater_need_held_the_work_up() {
    let others = |load: Load, of: Resource| judge(&load)[of as usize].unwrap();
    let full = |own, other| {
        with(|l| {
            l.processor = Some(1.);
            l.agents.waiting = Some(3);
            (l.agents.cores, l.others.cores) = (Some(own), Some(other));
        })
    };
    assert!(others(full(4., 5.), Resource::Processor).others);
    assert!(!others(full(5., 5.), Resource::Processor).others);
    let filled = |own, other| {
        with(|l| {
            l.memory.fill = Some(0.95);
            (l.agents.promised, l.others.promised) = (own, other);
            (l.agents.memory, l.others.memory) = (Some(1), Some(2));
        })
    };
    assert!(!others(filled(Some(9), Some(8)), Resource::Memory).others);
    assert!(others(filled(Some(8), Some(9)), Resource::Memory).others);
    assert!(
        others(filled(None, None), Resource::Memory).others,
        "in use"
    );
    let slow = |own| {
        with(|l| {
            l.disks[0].busy = Some(1.);
            l.disks[0].wait_ms = Some(50.);
            (l.agents.read, l.others.read) = (Some(own), Some(5e6));
        })
    };
    assert!(others(slow(1e6), Resource::Disk).others);
    assert!(!others(slow(9e6), Resource::Disk).others);
    // Nothing short: nobody's fault.
    let calm = with(|l| l.others.cores = Some(5.));
    assert!(!others(calm, Resource::Processor).others);
}

// From counters to loads.

fn program(parent: u32, start: u64, cpu: u64, role: Role) -> Program {
    Program {
        parent: Some(parent),
        start,
        cpu: Some(CpuTicks {
            user: cpu,
            system: 0,
        }),
        memory: Some(1000),
        promised: Some(2000),
        moved: Some((cpu * 10, cpu * 20)),
        waiting: Some(0),
        role,
    }
}

fn agent() -> Role {
    Role {
        entry: Some(Entry::Native(Agent::ClaudeCode)),
        ..Default::default()
    }
}

fn does(tool: Tool) -> Role {
    Role {
        tool: Some(tool),
        ..Default::default()
    }
}

/// `at` seconds after the start, with times counted in 100 a second.
fn sample(at: u64, programs: &[(u32, Program)]) -> Sample {
    Sample {
        at: SECOND * at as u32,
        wall: time("2026-12-01T10:00:00Z") + TimeDelta::seconds(at as i64),
        host: HostSample {
            logical_cpus: 10,
            total: Some(at * 1000),
            non_idle: Some(at * 300),
        },
        hz: 100,
        programs: programs.iter().cloned().collect(),
        agents: [(10, "Claude".to_owned())].into(),
        ..Default::default()
    }
}

/// What the last of these samples shows.
fn load_of(samples: Vec<Sample>) -> Option<Load> {
    let mut meter = Meter::default();
    let loads = samples.into_iter().map(|s| meter.read(s, SECOND * 60));
    loads.collect::<Vec<_>>().pop().flatten()
}

#[test]
fn a_load_is_what_grew_between_two_samples() {
    let counted = |at: u64, n: u64| Sample {
        waiting: Some(n),
        pressure: [Some(n * 1_000_000), Some(n * 500_000), None],
        memory: MemoryNow {
            used: Some(7),
            fill: Some(0.3),
            paged_out: Some(n * 10),
            paged_in: Some(n * 20),
            ..Default::default()
        },
        disks: vec![DiskCount {
            name: "sda".into(),
            solid: Some(false),
            busy: Some(SECOND * n as u32),
            waited: SECOND * 2 * n as u32,
            requests: n * 100,
            read: n * 1000,
            written: n * 3000,
        }],
        adapters: vec![AdapterCount {
            name: "eth0".into(),
            up: true,
            speed: Some(1e9),
            received: n * 50,
            sent: n * 60,
        }],
        segments: Some((n * 40, n)),
        ..sample(at, &[])
    };
    let load = load_of(vec![counted(10, 1), counted(15, 3)]).unwrap();
    assert_eq!((load.seconds, load.cores), (5., 10));
    assert_eq!((load.processor, load.waiting), (Some(0.3), Some(3)));
    let p = load.pressure;
    assert_eq!(
        (p.processor, p.memory, p.disk),
        (Some(0.4), Some(0.2), None)
    );
    let m = load.memory;
    assert_eq!((m.used, m.fill), (Some(7), Some(0.3)));
    assert_eq!((m.paged_out, m.paged_in), (Some(4.), Some(8.)));
    let d = &load.disks[0];
    assert_eq!(
        (d.busy, d.queue, d.wait_ms),
        (Some(0.4), Some(0.8), Some(20.))
    );
    assert_eq!((d.read, d.written), (Some(400.), Some(1200.)));
    let a = &load.adapters[0];
    assert_eq!((a.received, a.sent), (Some(20.), Some(24.)));
    assert_eq!(load.segments, Some((80., 2.)));
    assert!(!load.working && load.trees.is_empty());
}

#[test]
fn what_cannot_be_read_stays_unknown() {
    let load = load_of(vec![Sample::default(), {
        let mut s = Sample {
            at: SECOND * 5,
            ..Default::default()
        };
        s.disks.push(DiskCount::default());
        s.adapters.push(AdapterCount::default());
        s
    }]);
    let load = load.unwrap();
    assert_eq!((load.processor, load.waiting), (None, None));
    assert_eq!((load.memory.fill, load.memory.paged_in), (None, None));
    // New since the last sample: from when it counts is not known.
    let d = &load.disks[0];
    assert_eq!((d.busy, d.wait_ms, d.read), (None, None, None));
    assert_eq!(load.adapters[0].received, None);
    assert_eq!(load.agents, Use::default());
    let none = Load {
        working: true,
        ..Default::default()
    };
    assert_eq!(judge(&none), [None; 4]);
}

#[test]
fn a_counter_set_back_is_no_reading() {
    let paged = |at, n| Sample {
        memory: MemoryNow {
            paged_in: Some(n),
            ..Default::default()
        },
        ..sample(at, &[(10, program(1, 1, n, agent()))])
    };
    let load = load_of(vec![paged(0, 100), paged(5, 50)]).unwrap();
    assert_eq!(load.memory.paged_in, None);
    assert_eq!(load.trees[0].used.cores, None);
}

#[test]
fn a_disk_that_answers_nothing_waits_all_the_while() {
    let busy = |at: u64, busy| Sample {
        disks: vec![DiskCount {
            name: "sda".into(),
            busy: Some(SECOND * busy),
            requests: 7,
            ..Default::default()
        }],
        ..sample(at, &[])
    };
    let load = load_of(vec![busy(0, 0), busy(5, 5)]).unwrap();
    assert_eq!(load.disks[0].wait_ms, Some(5000.));
    let load = load_of(vec![busy(0, 0), busy(5, 0)]).unwrap();
    assert_eq!(load.disks[0].wait_ms, None, "nothing was asked");
}

#[test]
fn the_first_sample_and_one_after_a_sleep_tell_nothing() {
    assert!(load_of(vec![sample(0, &[])]).is_none());
    assert!(load_of(vec![sample(0, &[]), sample(60, &[])]).is_some());
    assert!(load_of(vec![sample(0, &[]), sample(61, &[])]).is_none());
    assert!(load_of(vec![sample(5, &[]), sample(5, &[])]).is_none());
    // The next one counts from there.
    let load = load_of(vec![sample(0, &[]), sample(900, &[]), sample(905, &[])]);
    assert_eq!(load.unwrap().seconds, 5.);
}

#[test]
fn an_agent_has_its_whole_tree_and_the_rest_is_others() {
    let at = |t: u64, n: u64| {
        let plain = Role::default();
        let mut all = vec![
            (1, program(0, 0, n, plain)),
            (10, program(1, 1, n * 2, agent())),
            (11, program(10, 2, n * 3, plain)),
        ];
        // Started in between: all it did, it did since.
        if t > 0 {
            all.push((12, program(11, 3, 500, plain)));
        }
        sample(t, &all)
    };
    let load = load_of(vec![at(0, 0), at(5, 100)]).unwrap();
    let [t] = &load.trees[..] else { panic!() };
    assert_eq!((t.agent.as_str(), t.pid, t.processes), ("Claude", 10, 3));
    assert_eq!(t.used.cores, Some(2.), "200, 300 and 500 of 100 a second");
    assert_eq!((t.used.memory, t.used.promised), (Some(3000), Some(6000)));
    assert_eq!((t.used.read, t.used.written), (Some(2000.), Some(4000.)));
    assert_eq!(load.agents, t.used);
    assert_eq!(load.others.cores, Some(0.2));
    assert_eq!(load.others.memory, Some(1000));
    assert!(t.working && load.working);
    assert_eq!(load.kind, Some(Kind::Chat));
    // A number that went to a new process is not the old one.
    let other = sample(5, &[(10, program(1, 4, 50, agent()))]);
    let load = load_of(vec![at(0, 100), other]).unwrap();
    assert_eq!(load.trees[0].used.cores, Some(0.1));
}

#[test]
fn others_get_what_agents_leave_of_a_disk_where_only_that_is_known() {
    let at = |t: u64, own: u64, all: u64| {
        let mut s = sample(
            t,
            &[
                (1, program(0, 0, 0, Role::default())),
                (10, program(1, 1, 0, agent())),
            ],
        );
        s.programs.get_mut(&1).unwrap().moved = None;
        s.programs.get_mut(&10).unwrap().moved = Some((own, 0));
        s.disks.push(DiskCount {
            read: all,
            ..Default::default()
        });
        s
    };
    let load = load_of(vec![at(0, 0, 0), at(5, 100, 600)]).unwrap();
    assert_eq!(load.others.read, Some(100.));
    // More from the cache than from the disk.
    let load = load_of(vec![at(0, 0, 0), at(5, 100, 50)]).unwrap();
    assert_eq!(load.others.read, Some(0.));
}

/// The load of an agent (10) and what runs below it, each with its parent.
fn below(first: Role, all: &[(u32, u32, Role)]) -> Load {
    both(first, all, 0)
}

/// The same with all of it at work.
fn below_busy(first: Role, all: &[(u32, u32, Role)]) -> Load {
    both(first, all, 10)
}

fn both(first: Role, all: &[(u32, u32, Role)], rate: u64) -> Load {
    let at = |t: u64| {
        let mut programs = vec![(10, program(1, 1, t * 10, first))];
        let more = all.iter();
        programs.extend(more.map(|&(pid, parent, role)| (pid, program(parent, 2, t * rate, role))));
        sample(t, &programs)
    };
    load_of(vec![at(0), at(5)]).unwrap()
}

#[test]
fn the_heaviest_work_of_all_agents_counts() {
    let load = below_busy(agent(), &[(20, 1, agent()), (21, 20, does(Tool::Build))]);
    let kinds: Vec<_> = load.trees.iter().filter_map(|t| t.kind).collect();
    assert_eq!(kinds, [Kind::Chat, Kind::Build]);
    assert_eq!((load.kind, load.builds), (Some(Kind::Build), 1));
    // A build that stands still is none at once with the others.
    let load = below(agent(), &[(20, 1, agent()), (21, 20, does(Tool::Build))]);
    assert_eq!((load.kind, load.builds), (Some(Kind::Chat), 0));
    assert_eq!(load.trees[1].builds, 0);
}

#[test]
fn a_benchmark_with_the_number_of_a_parent_that_ended_started_nothing() {
    let at = |t: u64| {
        let bench = program(1, 9, 0, does(Tool::Benchmark));
        sample(t, &[(5, bench), (10, program(5, 1, t * 10, agent()))])
    };
    let load = load_of(vec![at(0), at(5)]).unwrap();
    assert_eq!(load.trees[0].kind, Some(Kind::Chat));
}

#[test]
fn disks_and_adapters_are_told_by_their_names() {
    let at = |t: u64, order: [&str; 2]| {
        let mut s = sample(t, &[]);
        for name in order {
            let n = if name == "b" { 1000 } else { t };
            s.disks.push(DiskCount {
                name: name.into(),
                read: n,
                ..Default::default()
            });
            s.adapters.push(AdapterCount {
                name: name.into(),
                sent: n,
                ..Default::default()
            });
        }
        s
    };
    let load = load_of(vec![at(0, ["a", "b"]), at(5, ["b", "a"])]).unwrap();
    assert_eq!(load.disks[0].read, Some(0.));
    assert_eq!(load.disks[1].read, Some(1.));
    assert_eq!(load.adapters[0].sent, Some(0.));
    assert_eq!(load.adapters[1].sent, Some(1.));
}

#[test]
fn work_is_told_apart_by_the_tools_that_run() {
    use Tool::*;
    let kind = |all: &[(u32, u32, Role)]| {
        let load = below(agent(), all);
        (load.kind.unwrap(), load.builds)
    };
    assert_eq!(kind(&[]), (Kind::Chat, 0));
    assert_eq!(kind(&[(11, 10, does(Test))]), (Kind::Test, 0));
    assert_eq!(kind(&[(11, 10, does(Build))]), (Kind::Build, 1));
    // A test run that still compiles builds; its compilers are one build.
    let compiling = [
        (11, 10, does(Test)),
        (12, 11, does(Build)),
        (13, 11, does(Build)),
    ];
    assert_eq!(kind(&compiling), (Kind::Build, 1));
    // Two beside each other, one of them through a shell.
    let two = [
        (11, 10, does(Build)),
        (12, 11, does(Build)),
        (13, 10, Role::default()),
        (14, 13, does(Build)),
    ];
    assert_eq!(kind(&two), (Kind::Build, 2));
    let bench = Role {
        entry: Some(Entry::Manual(Agent::Other)),
        ..does(Benchmark)
    };
    let load = below(bench, &[(11, 10, agent()), (12, 11, does(Build))]);
    let kinds: Vec<_> = load.trees.iter().filter_map(|t| t.kind).collect();
    assert_eq!(kinds, [Kind::Benchmark], "the agent's build is quiet yet");
    assert_eq!(load.kind, Some(Kind::Benchmark));
    // The agents in it too, also through a shell.
    let shell = [
        (11, 10, Role::default()),
        (12, 11, agent()),
        (13, 12, does(Build)),
    ];
    let load = below_busy(bench, &shell);
    let kinds: Vec<_> = load.trees.iter().filter_map(|t| t.kind).collect();
    assert_eq!(kinds, [Kind::Benchmark; 2]);
}

#[test]
fn an_agent_works_until_it_was_quiet_for_a_minute() {
    let mut meter = Meter::default();
    let mut works = |t: u64, cpu: u64, waiting: u64| {
        let mut p = program(1, 1, cpu, agent());
        p.waiting = Some(waiting);
        let load = meter.read(sample(t, &[(10, p)]), SECOND * 60);
        load.map(|l| (l.working, l.kind.is_some(), l.trees[0].working))
    };
    assert_eq!(works(0, 0, 0), None);
    assert_eq!(
        works(5, 9, 0),
        Some((false, false, false)),
        "0.018 of a core"
    );
    assert_eq!(works(10, 19, 0), Some((true, true, true)), "0.02 of a core");
    assert_eq!(works(70, 19, 0), Some((true, true, true)));
    assert_eq!(works(71, 19, 0), Some((false, false, false)));
    // One that gets no core uses none.
    assert_eq!(works(76, 19, 1), Some((true, true, true)));
    // After a sleep nothing before it counts.
    assert_eq!(works(1000, 19, 0), None);
    assert_eq!(works(1005, 19, 0), Some((false, false, false)));
}

#[test]
fn a_window_works_only_while_a_tool_runs_in_it() {
    let window = Role {
        window: true,
        ..agent()
    };
    let load = below(window, &[]);
    assert!(!load.working && load.kind.is_none() && load.short == Mark::default());
    assert_eq!(
        load.agents.cores,
        Some(0.1),
        "it is an agent's all the same"
    );
    let load = below(window, &[(11, 10, does(Tool::Build))]);
    assert!(load.working && load.builds == 1);
}

#[test]
fn a_build_outlives_the_agent_that_began_it() {
    let at = |t: u64, there: bool| {
        let mut all = vec![(11, program(10, 2, t * 100, does(Tool::Build)))];
        if there {
            all.push((10, program(1, 1, 0, agent())));
        }
        sample(t, &all)
    };
    let mut meter = Meter::default();
    meter.read(at(0, true), SECOND * 60);
    meter.read(at(5, true), SECOND * 60);
    for t in [10, 15] {
        let load = meter.read(at(t, false), SECOND * 60).unwrap();
        let tree = &load.trees[0];
        assert_eq!((tree.agent.as_str(), tree.pid), ("Claude", 10));
        assert_eq!((load.kind, load.others.cores), (Some(Kind::Build), None));
    }
    // The agent's number goes to somebody else.
    let mut next = at(20, false);
    let new = program(1, 9, 0, Role::default());
    next.programs.insert(10, new);
    next.agents.clear();
    let load = meter.read(next, SECOND * 60).unwrap();
    assert_eq!(load.trees[0].agent, "Claude");
    assert_eq!(load.others.memory, Some(1000));
}

/// Agent 10 with the processes of each moment, five seconds apart, and the
/// lists others made before it. What comes back is who is in the tree, and
/// how many are not, at the end. Entries are number, start and parent.
type Row = (u32, u64, u32);

fn family(moments: &[(&[Row], &[Row])]) -> (Vec<u32>, usize) {
    let mut meter = Meter::default();
    let mut found = Default::default();
    for (i, (now, between)) in moments.iter().enumerate() {
        let one = |&(pid, start, parent): &Row| {
            let role = if pid == 10 { agent() } else { Role::default() };
            (pid, program(parent, start, 0, role))
        };
        let mut s = sample(5 * i as u64, &now.iter().map(one).collect::<Vec<_>>());
        s.between = between
            .iter()
            .map(|&(pid, start, parent)| Seen {
                pid,
                start,
                parent: Some(parent),
            })
            .collect();
        let of: BTreeMap<_, _> = s.programs.keys().map(|pid| (*pid, ())).collect();
        if let Some(load) = meter.read(s, SECOND * 60) {
            let inside = load.trees.iter().map(|t| t.processes).sum::<usize>();
            let pids = of.into_keys().filter(|pid| meter.owns(*pid)).collect();
            found = (pids, now.len() - inside);
        }
    }
    found
}

const AGENT: Row = (10, 1, 1);

#[test]
fn a_build_whose_shell_ended_stays_the_agents() {
    // The shell was seen, its build only after it had ended.
    let shell = (11, 2, 10);
    let build = (12, 3, 11);
    let first: (&[Row], &[Row]) = (&[AGENT, shell], &[]);
    assert_eq!(family(&[first, (&[AGENT, build], &[])]), (vec![10, 12], 0));
    // So does what the build starts later, and then alone.
    let below = (13, 9, 12);
    let then = (&[AGENT, build] as &[Row], &[] as &[Row]);
    let all = family(&[first, then, (&[AGENT, build, below], &[])]);
    assert_eq!(all, (vec![10, 12, 13], 0));
    let all = family(&[first, then, (&[build], &[]), (&[build, below], &[])]);
    assert_eq!(all, (vec![12, 13], 0), "the agent ended too");
    // The same after the view has run for a while.
    let after = [AGENT, build];
    let mut long = vec![first; 20];
    long.push((&after, &[]));
    assert_eq!(family(&long), (vec![10, 12], 0));
    // Nobody saw this one's parent.
    let all = family(&[(&[AGENT], &[]), (&[AGENT, build], &[])]);
    assert_eq!(all, (vec![10], 1));
}

#[test]
fn a_view_that_saw_the_shell_tells_whose_the_build_is() {
    let (shell, inner) = ((11, 2, 10), (12, 3, 11));
    let build = (13, 4, 12);
    let first: (&[Row], &[Row]) = (&[AGENT], &[]);
    let all = family(&[first, (&[AGENT, build], &[AGENT, shell, inner])]);
    assert_eq!(all, (vec![10, 13], 0), "through two that ended");
    let all = family(&[first, (&[AGENT, build], &[AGENT, shell])]);
    assert_eq!(all, (vec![10], 1), "one between them was not seen");
    // Linux gives it to the first process once its shell has ended.
    let (started, given) = ((13, 4, 11), (13, 4, 1));
    let init = (1, 0, 0);
    let first: (&[Row], &[Row]) = (&[init, AGENT], &[]);
    let seen = [init, AGENT, shell, started];
    let then: (&[Row], &[Row]) = (&[init, AGENT, given], &seen);
    assert_eq!(family(&[first, then]), (vec![10, 13], 1));
    let later: (&[Row], &[Row]) = (&[init, AGENT, given], &[]);
    assert_eq!(family(&[first, then, later, later]), (vec![10, 13], 1));
}

#[test]
fn a_number_used_again_is_another_process() {
    let (shell, build) = ((11, 2, 10), (12, 3, 11));
    let first: (&[Row], &[Row]) = (&[AGENT, shell], &[]);
    let then: (&[Row], &[Row]) = (&[AGENT, build], &[]);
    // The build's number with another start.
    let other = (12, 9, 1);
    let all = family(&[first, then, (&[AGENT, other], &[])]);
    assert_eq!(all, (vec![10], 1));
    // The shell's number went to a younger process: the older one counts.
    let young = (11, 8, 1);
    let all = family(&[first, (&[AGENT, build, young], &[])]);
    assert_eq!(all, (vec![10, 12], 1));
    // And a child of the younger one is none of the agent's.
    let child = (14, 9, 11);
    let all = family(&[first, (&[AGENT, build, child], &[(11, 8, 1)])]);
    assert_eq!(all, (vec![10, 12], 1));
    // A process is not older than its parent.
    let old = (12, 1, 11);
    let all = family(&[first, (&[AGENT, old], &[])]);
    assert_eq!(all, (vec![10], 1));
    // Two that name each other end the search.
    let (a, b) = ((20, 5, 21), (21, 5, 20));
    let round: (&[Row], &[Row]) = (&[AGENT, a, b], &[]);
    assert_eq!(family(&[first, round]), (vec![10], 2));
}

#[test]
fn after_a_sleep_a_number_seen_before_says_nothing() {
    let at = |t: u64, all: &[Row]| {
        let one = |&(pid, start, parent): &Row| {
            let role = if pid == 10 { agent() } else { Role::default() };
            (pid, program(parent, start, 0, role))
        };
        sample(t, &all.iter().map(one).collect::<Vec<_>>())
    };
    let owns = |seconds| {
        let mut meter = Meter::default();
        meter.read(at(0, &[AGENT, (11, 2, 10), (15, 2, 11)]), SECOND * 60);
        // The shell is gone, its number may have been used in between.
        let next = [AGENT, (12, 3, 11), (15, 2, 11)];
        meter.read(at(seconds, &next), SECOND * 60);
        (meter.owns(12), meter.owns(15))
    };
    assert_eq!(owns(60), (true, true));
    assert_eq!(owns(61), (false, true), "one seen in the tree stays in it");
}

#[test]
fn an_agent_that_a_benchmark_started_is_one_after_both_ended() {
    let bench = Role {
        entry: Some(Entry::Manual(Agent::Other)),
        ..does(Tool::Benchmark)
    };
    let at = |t: u64, there: bool| {
        let mut all = vec![(12, program(11, 3, t * 100, does(Tool::Build)))];
        if there {
            all.push((10, program(1, 1, 0, bench)));
            all.push((11, program(10, 2, 0, agent())));
        }
        sample(t, &all)
    };
    let mut meter = Meter::default();
    meter.read(at(0, true), SECOND * 60);
    meter.read(at(5, true), SECOND * 60);
    let load = meter.read(at(10, false), SECOND * 60).unwrap();
    assert_eq!(load.trees[0].kind, Some(Kind::Benchmark));
}

#[test]
fn lists_of_a_view_wait_for_the_next_reading() {
    let mut list = crate::Snapshot::default();
    let process = crate::ProcessSample {
        parent: Some(3),
        start: 5,
        ..Default::default()
    };
    list.processes.insert(7, process);
    let mut lists = Vec::new();
    collect::note(&mut lists, &list, false);
    let seen = Seen {
        pid: 7,
        start: 5,
        parent: Some(3),
    };
    assert_eq!(lists, [seen]);
    collect::note(&mut lists, &list, true);
    assert!(lists.is_empty(), "switched off, nothing is kept");
    // Where nobody takes them they do not pile up.
    lists = vec![seen; 200_000];
    collect::note(&mut lists, &list, false);
    assert_eq!(lists.len(), 1);
}

#[test]
fn a_load_says_what_is_short() {
    let at = |t: u64| {
        let mut s = sample(t, &[(10, program(1, 1, t * 100, agent()))]);
        s.memory.fill = Some(0.99);
        s
    };
    let load = load_of(vec![at(0), at(5)]).unwrap();
    assert_eq!(load.short.memory, Some(true));
    assert_eq!((load.short.processor, load.short.disk), (Some(false), None));
}

// What a process is.

fn command(image: &str, args: &str) -> Command {
    Command {
        image: image.into(),
        argv: args.split_whitespace().map(str::to_owned).collect(),
        ..Default::default()
    }
}

#[test]
fn tools_are_known_by_name_and_first_word() {
    use Tool::*;
    for (line, is) in [
        ("rustc.exe --crate-name x", Some(Build)),
        ("/usr/bin/c++ a.cc", Some(Build)),
        ("link.exe", Some(Build)),
        ("cargo.exe build --release", Some(Build)),
        ("cargo clippy", Some(Build)),
        ("cargo run --bin test", Some(Build)),
        ("cargo +nightly test --offline", Some(Test)),
        ("cargo nextest run", Some(Test)),
        ("cargo bench", Some(Benchmark)),
        ("cargo fmt", None),
        ("cargo", None),
        ("go test ./...", Some(Test)),
        ("npm run test:unit", Some(Test)),
        ("npm run build", Some(Build)),
        ("npm run dev", None),
        ("npm install", None),
        ("gradle :app:test", Some(Test)),
        ("node C:/x/npm-cli.js run build", Some(Build)),
        ("node node_modules/jest/bin/jest.js", Some(Test)),
        ("node server.js", None),
        ("python3.12 -m pytest -q", Some(Test)),
        ("python.exe tools/pytest", Some(Test)),
        ("python3 -X dev -m pytest", Some(Test)),
        ("python build.py", None),
        ("aeon.exe bench run", Some(Benchmark)),
        ("aeon run --agent X", None),
        ("aeon top", None),
        ("ctest", Some(Test)),
        ("notepad.exe build", None),
    ] {
        let (image, args) = line.split_once(' ').unwrap_or((line, ""));
        assert_eq!(tool(image, &command("", args).argv), is, "{line}");
    }
}

#[test]
fn roles_tell_agents_from_windows() {
    let claude = command("/home/u/.local/bin/claude", "-p hi");
    assert_eq!(role("claude", Some(&claude)), agent());
    let search = command("rg", "--ant-search-server");
    assert_eq!(role("claude.exe", Some(&search)), Role::default());
    let window = command("claude.exe", "--type=renderer");
    assert!(role("claude.exe", Some(&window)).window);
    // Its own file name says nothing, its folder does.
    let app = command(
        "C:\\Program Files\\WindowsApps\\OpenAI.Codex_1\\app\\ChatGPT.exe",
        "",
    );
    let app = role("ChatGPT.exe", Some(&app));
    assert!(app.window && app.entry == Some(Entry::Native(Agent::Codex)));
    assert_eq!(role("ChatGPT.exe", None).entry, None);
    let bench = role("aeon", Some(&command("aeon", "bench rate")));
    assert_eq!(bench.entry, Some(Entry::Manual(Agent::Other)));
    assert_eq!(role("aeon", Some(&command("aeon", "top"))), Role::default());
    assert_eq!(role("bash", None), Role::default());
}

#[test]
fn a_process_is_asked_for_its_command_once() {
    let mut known = Known::default();
    let asked = std::cell::Cell::new(0);
    let mut ask = |start, name: &str, answer: Option<Command>| {
        let read = || {
            asked.set(asked.get() + 1);
            answer
        };
        let role = known.role(7, start, Some(1), name, || name.to_owned(), read);
        (role.tool, asked.get())
    };
    // Not readable yet: asked again.
    assert_eq!(ask(1, "cargo", None), (None, 1));
    let test = Some(command("cargo", "test"));
    assert_eq!(ask(1, "cargo", test.clone()), (Some(Tool::Test), 2));
    assert_eq!(ask(1, "cargo", None), (Some(Tool::Test), 2));
    // A copy of the shell became another program, or the number was reused.
    assert_eq!(ask(1, "rustc", None), (Some(Tool::Build), 2));
    assert_eq!(ask(2, "cargo", test), (Some(Tool::Test), 3));
    let build = Some(command("cargo", "build"));
    assert_eq!(ask(3, "cargo", build), (Some(Tool::Build), 4));
    assert_eq!(
        ask(3, "bash", None),
        (None, 4),
        "its arguments do not matter"
    );
}

#[test]
fn a_program_that_renamed_its_process_is_known_by_the_name() {
    let mut known = Known::default();
    let read = || Some(command("/usr/bin/node", ""));
    let role = known.role(7, 1, Some(1), "claude", || "/usr/bin/node".into(), read);
    assert_eq!(role, agent());
}

#[test]
fn agents_have_the_names_that_runs_give_them() {
    let mut known = Known::default();
    let mut add = |pid, parent, name: &str, args: &str| {
        let read = || Some(command(name, args));
        known.role(pid, 1, Some(parent), name, || name.to_owned(), read)
    };
    let roles = [
        add(5, 1, "aeon", "run --agent Kestrel --task T1 -- python x.py"),
        add(6, 5, "python", "x.py"),
        add(7, 1, "claude", ""),
    ];
    let mut s = Sample::default();
    for (pid, role) in [5, 6, 7].into_iter().zip(roles) {
        s.programs.insert(pid, program(1, 1, 0, role));
    }
    let names = known.agents(|_| true).clone();
    work::name_agents(&names, &mut s);
    assert_eq!(s.agents[&6], "Kestrel");
    assert_eq!(s.programs[&6].role.entry, Some(Entry::Manual(Agent::Other)));
    assert_eq!(s.agents[&7], "Claude");
    assert!(!s.agents.contains_key(&5) && s.programs[&5].role.entry.is_none());
    // Gone ones are forgotten.
    assert_eq!(known.agents(|pid| pid == 7).len(), 1);
}

// The records.

fn gather(gather: &mut Gather, from: &str, seconds: i64, load: &Load) -> Vec<Stretch> {
    let step = load.seconds as i64;
    let ends = (1..=seconds / step).map(|i| time(from) + TimeDelta::seconds(i * step));
    ends.filter_map(|now| gather.add(load, now)).collect()
}

#[test]
fn ten_minutes_make_one_record() {
    let mut g = Gather::default();
    let mut load = quiet();
    load.memory.fill = Some(0.95);
    load.builds = 3;
    let done = gather(&mut g, "2026-12-01T10:04:00Z", 960, &load);
    let [first] = &done[..] else {
        panic!("{done:?}")
    };
    assert_eq!(first.at, time("2026-12-01T10:00:00Z"));
    assert_eq!(first.v, stretch::VERSION);
    let t = first.kinds[&Kind::Build];
    assert_eq!(t.work, 360.);
    assert_eq!(t.found[Resource::Memory as usize], [360., 360., 0.]);
    assert_eq!(t.found[Resource::Processor as usize], [360., 0., 0.]);
    assert_eq!(first.builds[&3], t);
    assert_eq!((first.agents.processor, first.agents.memory), (0.4, 0.3));
    assert_eq!((first.others.processor, first.others.memory), (0.1, 0.1));
    assert_eq!(first.agents.disk, 2e6);
    assert!(first.disks.is_empty());
    let last = g.end().unwrap();
    assert_eq!(last.at, time("2026-12-01T10:10:00Z"));
    assert_eq!(last.all().work, 600.);
    assert!(g.end().is_none());
}

#[test]
fn time_without_work_is_not_recorded_and_not_counted() {
    let mut g = Gather::default();
    let idle = with(|l| {
        l.working = false;
        l.kind = None;
        l.memory.fill = Some(0.99);
    });
    assert!(gather(&mut g, "2026-12-01T10:00:00Z", 1200, &idle).is_empty());
    assert!(g.end().is_none());
    gather(&mut g, "2026-12-01T10:00:00Z", 300, &idle);
    gather(&mut g, "2026-12-01T10:05:00Z", 100, &quiet());
    let all = g.end().unwrap().all();
    assert_eq!((all.work, all.found[1]), (100., [100., 0., 0.]));
}

#[test]
fn what_cannot_be_read_is_not_counted_as_good() {
    let mut g = Gather::default();
    let blind = with(|l| l.disks.clear());
    gather(&mut g, "2026-12-01T10:00:00Z", 100, &blind);
    let all = g.end().unwrap().all();
    assert_eq!(all.found[Resource::Disk as usize], [0.; 3]);
    assert_eq!(all.found[Resource::Memory as usize], [100., 0., 0.]);
}

#[test]
fn a_record_names_the_disk_that_was_slow() {
    let mut g = Gather::default();
    let load = with(|l| {
        let fast = l.disks[0].clone();
        l.disks[0].busy = Some(1.);
        l.disks[0].wait_ms = Some(99.);
        l.disks.push(Disk {
            name: "disk 1".into(),
            ..fast
        });
    });
    gather(&mut g, "2026-12-01T10:00:00Z", 100, &load);
    let disks = g.end().unwrap().disks;
    assert_eq!(disks, BTreeMap::from([("disk 0".into(), 100.)]));
    // Slow, but nobody here waits for it.
    let mut other = load;
    (other.agents.read, other.agents.written) = (Some(0.), Some(0.));
    gather(&mut g, "2026-12-01T10:00:00Z", 100, &other);
    assert!(g.end().unwrap().disks.is_empty());
}

/// A stretch of builds with memory short for so long, by whom.
fn built(at: DateTime<Utc>, work: f64, short: f64, others: f64) -> Stretch {
    let mut t = Tally {
        work,
        found: [[work, 0., 0.]; 4],
    };
    t.found[Resource::Memory as usize] = [work, short, others];
    Stretch {
        v: stretch::VERSION,
        at,
        kinds: [(Kind::Build, t)].into(),
        ..Default::default()
    }
}

/// So many of them, each ten minutes after the one before.
fn many(n: usize, short: f64) -> Vec<Stretch> {
    let first = time("2026-12-01T00:00:00Z");
    let at = |i: usize| first + TimeDelta::minutes(10 * i as i64);
    (0..n).map(|i| built(at(i), 600., short, 0.)).collect()
}

#[test]
fn records_are_read_back_for_two_weeks() {
    let dir = crate::scratch::test_dir("machine-read");
    let now = time("2026-12-20T12:00:00Z");
    assert_eq!(stretch::read(&dir, now).unwrap(), []);
    let ages = [
        TimeDelta::days(91),
        TimeDelta::days(14),
        TimeDelta::days(14) - TimeDelta::minutes(10),
        TimeDelta::zero(),
        // Written while the clock was ahead.
        TimeDelta::minutes(-10),
    ];
    let all = ages.map(|age| built(now - age, 600., 60., 6.));
    for s in &all {
        stretch::append(&dir, s).unwrap();
    }
    assert_eq!(stretch::read(&dir, now).unwrap(), all[2..4]);
    stretch::prune(&dir, now).unwrap();
    let text = || std::fs::read_to_string(dir.join(stretch::FILE)).unwrap();
    assert_eq!(text().lines().count(), 4, "91 days are too old");
    assert!(!text().contains("2026-09-20"));
    let kept = text();
    stretch::prune(&dir, now).unwrap();
    assert_eq!(text(), kept);
    assert_eq!(std::fs::read_dir(&*dir).unwrap().count(), 1);
}

#[test]
fn a_torn_line_costs_only_itself() {
    let dir = crate::scratch::test_dir("machine-torn");
    let now = time("2026-12-20T12:00:00Z");
    let s = built(now, 600., 0., 0.);
    std::fs::write(dir.join(stretch::FILE), "{\"v\":1,\"at\":\"2026-12-2").unwrap();
    stretch::append(&dir, &s).unwrap();
    let mut later = s.clone();
    later.v = stretch::VERSION + 1;
    stretch::append(&dir, &later).unwrap();
    assert_eq!(
        stretch::read(&dir, now).unwrap(),
        [s],
        "nor another version's"
    );
}

#[test]
fn a_time_that_came_twice_is_one_finding() {
    let dir = crate::scratch::test_dir("machine-twice");
    let now = time("2026-12-20T12:00:00Z");
    let mut one = built(now, 300., 30., 0.);
    one.agents.processor = 0.2;
    one.builds.insert(2, one.all());
    one.disks.insert("disk 0".into(), 5.);
    let mut two = built(now, 100., 10., 10.);
    two.agents.processor = 0.6;
    two.builds.insert(2, two.all());
    two.disks.insert("disk 0".into(), 6.);
    stretch::append(&dir, &one).unwrap();
    stretch::append(&dir, &two).unwrap();
    let read = stretch::read(&dir, now).unwrap();
    let [both] = &read[..] else { panic!() };
    assert_eq!(both.all().work, 400.);
    assert_eq!(both.all().found[1], [400., 40., 10.]);
    assert_eq!(both.builds[&2].work, 400.);
    assert_eq!(both.disks["disk 0"], 11.);
    assert!(
        (both.agents.processor - 0.3).abs() < 1e-9,
        "by their weight"
    );
    assert_eq!(report(&read).computer.stretches, 1);
}

#[test]
fn a_record_has_no_more_digits_than_it_knows() {
    let mut g = Gather::default();
    let odd = with(|l| l.seconds = 5.012_345_678);
    g.add(&odd, time("2026-12-01T10:00:10Z"));
    let s = g.end().unwrap();
    assert_eq!((s.all().work, s.builds[&1].work), (5., 5.));
}

#[test]
fn a_record_is_small_and_holds_no_names() {
    let mut g = Gather::default();
    let load = with(|l| {
        l.trees[0].agent = "Secretive".into();
        l.adapters[0].name = "Home of Ada".into();
    });
    gather(&mut g, "2026-12-01T10:00:00Z", 600, &load);
    let line = crate::canonical::to_string(&g.end().unwrap()).unwrap();
    assert!(line.len() < 700, "{} {line}", line.len());
    assert!(
        !line.contains("Secretive") && !line.contains("Ada"),
        "{line}"
    );
}

// The grade.

#[test]
fn letters_change_at_their_borders() {
    use Letter::*;
    for (percent, letter) in [
        (100., Aaa),
        (98.01, Aaa),
        (98., Aa),
        (95., Aa),
        (94.99, A),
        (90., A),
        (89.99, B),
        (80., B),
        (79.99, C),
        (70., C),
        (69.99, D),
        (60., D),
        (59.99, F),
        (0., F),
        // As reckoned: 100 less 5, 2 and 10 hundredths.
        (100. * (1. - 0.05), Aa),
        (100. * (1. - 0.02), Aa),
        (100. * (1. - 0.1), A),
        (94.999_999_999_9, Aa),
        (98.000_000_000_1, Aa),
    ] {
        assert_eq!(Letter::of(percent), letter, "{percent}");
    }
    let names = [F, D, C, B, A, Aa, Aaa].map(Letter::name);
    assert_eq!(names, ["F", "D", "C", "B", "A", "AA", "AAA"]);
}

#[test]
fn the_interval_narrows_with_more_stretches() {
    let near = |(a, b): (f64, f64), (c, d): (f64, f64)| {
        assert!((a - c).abs() < 5e-4 && (b - d).abs() < 5e-4, "{a} {b}");
    };
    // Wilson's, as tables have it.
    near(interval(0.5, 100), (0.4038, 0.5962));
    near(interval(0., 30), (0., 0.1135));
    near(interval(1., 30), (0.8865, 1.));
    near(interval(0.14, 100), (0.0853, 0.2214));
    near(interval(0.14, 2000), (0.1255, 0.1559));
}

#[test]
fn there_is_no_grade_before_thirty_stretches() {
    let r = report(&many(29, 0.));
    assert_eq!(r.computer.grade, None);
    assert_eq!(r.computer.line(), "measuring, 29 of 30");
    assert_eq!(r.resources[&Resource::Memory].grade, None);
    assert!(r.helps.is_empty());
    assert!(report(&many(30, 0.)).computer.grade.is_some());
    // Half a stretch of work is one, less is none.
    let of = |work| {
        let mut all = many(29, 0.);
        all.push(built(time("2026-12-05T00:00:00Z"), work, 0., 0.));
        report(&all).computer.stretches
    };
    assert_eq!((of(300.), of(299.)), (30, 29));
    assert_eq!(report(&[]).computer.line(), "measuring, 0 of 30");
}

#[test]
fn a_letter_whose_interval_spans_two_shows_both() {
    let letter = |n, short| report(&many(n, short)).computer.grade.unwrap();
    // 14% of 600 seconds.
    let g = letter(2000, 84.);
    assert_eq!((g.letter.as_str(), g.middle), ("B", Letter::B));
    assert_eq!(g.reason, "memory is short 14% of working time");
    assert_eq!(g.weakest, Some(Resource::Memory));
    assert!((g.short - 0.14).abs() < 1e-9 && g.from < 0.14 && g.to > 0.14);
    assert_eq!(letter(300, 66.).letter, "B to A");
    assert_eq!(letter(30, 0.).letter, "B to AAA");
    let best = letter(300, 0.);
    assert_eq!((best.letter.as_str(), best.weakest), ("AAA", None));
    assert_eq!(best.reason, "nothing was short");
    assert_eq!(
        letter(2000, 3.).reason,
        "memory is short under 1% of working time"
    );
    let line = report(&many(2000, 84.)).computer.line();
    assert_eq!(
        format!("Computer {line}"),
        "Computer B: memory is short 14% of working time"
    );
}

#[test]
fn the_computer_is_as_good_as_its_weakest_resource() {
    let mut all = many(100, 60.);
    for s in &mut all {
        let t = s.kinds.get_mut(&Kind::Build).unwrap();
        t.found[Resource::Disk as usize] = [600., 200., 0.];
        // Read in too few of them, however bad.
        t.found[Resource::Network as usize] = [0.; 3];
    }
    for (s, known) in all.iter_mut().zip([300., 299.]) {
        let t = s.kinds.get_mut(&Kind::Build).unwrap();
        t.found[Resource::Network as usize] = [known, known, 0.];
    }
    let r = report(&all);
    let g = r.computer.grade.unwrap();
    assert_eq!((g.weakest, g.middle), (Some(Resource::Disk), Letter::D));
    let of = |of| &r.resources[&of];
    assert_eq!(
        of(Resource::Memory).grade.as_ref().unwrap().middle,
        Letter::A
    );
    assert_eq!(of(Resource::Network).line(), "measuring, 1 of 30");
}

#[test]
fn each_kind_of_work_has_a_grade_of_its_own() {
    let mut all = many(40, 150.);
    for s in &mut all[..35] {
        let calm = Tally {
            work: 600.,
            found: [[600., 0., 0.]; 4],
        };
        s.kinds.insert(Kind::Chat, calm);
    }
    let r = report(&all);
    let middle = |k: &Kind| r.work[k].grade.as_ref().unwrap().middle;
    assert_eq!(middle(&Kind::Build), Letter::C);
    assert_eq!(middle(&Kind::Chat), Letter::Aaa);
    assert_eq!((r.work.len(), r.work[&Kind::Chat].stretches), (2, 35));
    // 150 of 600 in 40, and 1200 of work in 35 of them.
    let short = r.computer.grade.unwrap().short;
    assert!((short - 6000. / 45_000.).abs() < 1e-9, "{short}");
}

#[test]
fn a_grade_says_who_held_the_work_up() {
    let at = |i: i64| time("2026-12-01T00:00:00Z") + TimeDelta::minutes(10 * i);
    let of = |others| -> Vec<_> { (0..40).map(|i| built(at(i), 600., 100., others)).collect() };
    let r = report(&of(80.));
    let g = r.computer.grade.unwrap();
    assert!((g.others - 0.8).abs() < 1e-9);
    assert!(g.cause().unwrap().contains("other programs"));
    let said = "other programs took more than the agents in 80%";
    assert!(r.helps.iter().any(|h| h.contains(said)), "{:?}", r.helps);
    let r = report(&of(50.));
    let g = r.computer.grade.unwrap();
    assert!(g.cause().unwrap().contains("agents' own"));
    assert!(r.helps.iter().all(|h| !h.contains("other programs")));
    assert_eq!(report(&many(40, 0.)).computer.grade.unwrap().cause(), None);
    // Whose bytes fill an adapter is not told.
    let mut net = many(40, 0.);
    for s in &mut net {
        s.kinds.get_mut(&Kind::Build).unwrap().found[3] = [600., 100., 0.];
    }
    let g = report(&net).computer.grade.unwrap();
    assert_eq!((g.weakest, g.cause()), (Some(Resource::Network), None));
}

/// Advice from an hour with each of these numbers of builds, by the seconds
/// in it that memory was short.
fn advice(builds: &[(u32, f64)]) -> Vec<String> {
    let mut all = many(40, 100.);
    for &(n, short) in builds {
        let mut t = Tally {
            work: 3600.,
            found: [[3600., 0., 0.]; 4],
        };
        t.found[Resource::Memory as usize][1] = short;
        all[0].builds.insert(n, t);
    }
    report(&all).helps
}

#[test]
fn advice_says_how_many_builds_fit() {
    let first = |builds: &[(u32, f64)]| advice(builds).remove(0);
    let three = [(1, 0.), (2, 0.), (3, 180.), (4, 2160.), (5, 3600.)];
    assert_eq!(
        first(&three),
        "3 builds at once fit in memory; the 4th was short 60% of the time"
    );
    assert_eq!(
        first(&[(1, 0.), (3, 2160.)]),
        "1 build at a time fits in memory; with 3 it was short 60% of the time"
    );
    assert_eq!(
        first(&[(1, 360.)]),
        "even with 1 build at a time memory was short 10% of the time"
    );
    assert_eq!(
        first(&[(2, 400.)]),
        "with 2 builds at once memory was short 11% of the time"
    );
    for (n, th) in [
        (2, "2nd"),
        (3, "3rd"),
        (11, "11th"),
        (12, "12th"),
        (21, "21st"),
    ] {
        let said = first(&[(n - 1, 0.), (n, 3600.)]);
        assert!(said.contains(&format!("; the {th} was")), "{said}");
    }
    // 5% to 10% is neither.
    assert_eq!(advice(&[(1, 0.), (2, 300.)]).len(), 1);
    let last = advice(&three).pop().unwrap();
    assert!(
        last.contains("is short 17% of working time: more memory, or fewer builds at once"),
        "{last}"
    );
}

#[test]
fn a_few_minutes_with_many_builds_are_no_advice() {
    let mut all = many(40, 100.);
    let of = |work: f64| Tally {
        work,
        found: [[work, work, 0.]; 4],
    };
    all[0].builds.insert(6, of(1799.));
    let r = report(&all);
    assert!(r.builds[&6].short.is_empty());
    assert!(r.helps.iter().all(|h| !h.contains('6')), "{:?}", r.helps);
    all[1].builds.insert(6, of(1.));
    assert_eq!(report(&all).builds[&6].short[&Resource::Memory], 1.);
}

#[test]
fn advice_is_only_for_what_is_short() {
    // 5% is AA: nothing to do.
    assert!(report(&many(400, 30.)).helps.is_empty());
    assert_eq!(report(&many(400, 31.)).helps.len(), 1);
    let mut all = many(40, 0.);
    for s in &mut all {
        s.kinds.get_mut(&Kind::Build).unwrap().found[2] = [600., 90., 0.];
        s.disks = [("disk 0".into(), 9.), ("disk 1".into(), 90.)].into();
    }
    let helps = report(&all).helps;
    assert!(helps[0].contains("in place of disk 1"), "{helps:?}");
}

#[test]
fn shares_are_averages_over_the_working_time() {
    let mut all = many(2, 0.);
    all[0].agents.processor = 0.5;
    all[0].others.memory = 0.3;
    let calm = Tally {
        work: 200.,
        ..Default::default()
    };
    all[1].kinds = [(Kind::Chat, calm)].into();
    let r = report(&all);
    assert!((r.agents.processor - 0.375).abs() < 1e-9);
    assert!((r.others.memory - 0.225).abs() < 1e-9);
}

// Reading on and on.

/// A computer on which an agent works and memory is short.
fn working(at: u64, wall: DateTime<Utc>) -> Sample {
    let mut s = sample(at, &[(10, program(1, 1, at * 100, agent()))]);
    s.wall = wall;
    s.memory.fill = Some(0.99);
    s.miss("disks", "none here");
    s
}

fn lines(dir: &std::path::Path) -> Vec<Stretch> {
    let text = std::fs::read_to_string(dir.join(stretch::FILE)).unwrap_or_default();
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// Steps five seconds apart; `clock` is what the wall shows at the first.
fn steps(c: &mut Collector, from: u64, n: u64, clock: &str) -> Reading {
    let wall = |i: u64| time(clock) + TimeDelta::seconds(5 * i as i64);
    let one = |i: u64| c.step(|| working(from + 5 * i, wall(i)));
    (0..n).map(one).last().unwrap()
}

#[test]
fn a_collector_reads_and_records() {
    let dir = crate::scratch::test_dir("machine-collect");
    let mut c = Collector::new(&dir);
    let first = steps(&mut c, 0, 1, "2026-12-01T10:00:00Z");
    assert!(first.load.is_none() && first.at.is_some());
    assert_eq!(first.recording, Recording::Here);
    assert_eq!(first.missing["disks"], "none here");
    assert_eq!(first.line(), None);
    let r = steps(&mut c, 5, 120, "2026-12-01T10:00:05Z");
    let line = r.line().unwrap();
    assert!(
        line.contains("\"at\":\"2026-12-01T10:10:00.000Z\""),
        "{line}"
    );
    assert!(line.contains("\"working\":true"), "{line}");
    assert!(r.load.unwrap().working);
    assert_eq!(r.report.computer.stretches, 0);
    assert!(lines(&dir).is_empty(), "it is not over yet");
    let r = steps(&mut c, 605, 1, "2026-12-01T10:10:05Z");
    let [line] = &lines(&dir)[..] else { panic!() };
    assert_eq!(
        (line.at, line.all().work),
        (time("2026-12-01T10:00:00Z"), 600.)
    );
    assert_eq!(r.report.computer.stretches, 1, "and it counts at once");
    c.end();
    assert_eq!(lines(&dir)[1].all().work, 5.);
}

#[test]
fn a_clock_that_was_set_begins_another_stretch() {
    let dir = crate::scratch::test_dir("machine-clock");
    let mut c = Collector::new(&dir);
    steps(&mut c, 0, 61, "2026-12-01T10:00:00Z");
    // Two minutes back: the same ten minutes once more.
    steps(&mut c, 305, 25, "2026-12-01T10:03:05Z");
    let [line] = &lines(&dir)[..] else { panic!() };
    assert_eq!(line.all().work, 300.);
    // An hour ahead. The five seconds before belong to where they began.
    steps(&mut c, 430, 2, "2026-12-01T11:05:10Z");
    assert_eq!(lines(&dir).len(), 2);
    c.end();
    let all = lines(&dir);
    assert_eq!(all[1].at, time("2026-12-01T10:00:00Z"));
    assert_eq!(all[2].at, time("2026-12-01T11:00:00Z"));
    let read = stretch::read(&dir, time("2026-12-01T12:00:00Z")).unwrap();
    assert_eq!(read.len(), 2, "not three findings");
}

#[test]
fn a_sleep_is_no_working_time() {
    let dir = crate::scratch::test_dir("machine-sleep");
    let mut c = Collector::new(&dir);
    steps(&mut c, 0, 25, "2026-12-01T10:00:00Z");
    // Windows counts the sleep on both clocks, Linux on the wall's alone.
    let r = steps(&mut c, 8000, 1, "2026-12-01T12:13:20Z");
    assert!(r.load.is_none());
    let r = steps(&mut c, 8070, 1, "2026-12-01T12:14:30Z");
    assert!(r.load.is_none(), "seventy seconds");
    steps(&mut c, 8075, 24, "2026-12-01T12:14:35Z");
    steps(&mut c, 8195, 2, "2026-12-01T15:00:00Z");
    c.end();
    let all: Vec<_> = lines(&dir).iter().map(|s| (s.at, s.all().work)).collect();
    assert_eq!(
        all,
        [
            (time("2026-12-01T10:00:00Z"), 120.),
            (time("2026-12-01T12:10:00Z"), 120.),
            (time("2026-12-01T14:50:00Z"), 5.),
            (time("2026-12-01T15:00:00Z"), 5.),
        ]
    );
}

#[test]
fn one_of_two_aeons_writes() {
    let dir = crate::scratch::test_dir("machine-two");
    let (mut a, mut b) = (Collector::new(&dir), Collector::new(&dir));
    steps(&mut a, 0, 2, "2026-12-01T10:00:00Z");
    let r = steps(&mut b, 0, 2, "2026-12-01T10:00:00Z");
    assert_eq!(r.recording, Recording::Elsewhere);
    assert!(r.load.is_some(), "it shows the load all the same");
    steps(&mut b, 10, 1, "2026-12-01T10:00:10Z");
    steps(&mut b, 15, 2, "2026-12-01T10:12:00Z");
    b.end();
    assert!(lines(&dir).is_empty());
    assert_eq!(collect::recording(&dir), Recording::Elsewhere);
    a.end();
    drop(a);
    assert_eq!(collect::recording(&dir), Recording::No);
    // The other goes on with it.
    let r = steps(&mut b, 25, 2, "2026-12-01T10:12:10Z");
    assert_eq!(r.recording, Recording::Here);
    b.end();
    let work: Vec<_> = lines(&dir).iter().map(|s| s.all().work).collect();
    assert_eq!(work, [5., 10.]);
}

#[test]
fn switched_off_nothing_is_read() {
    let dir = crate::scratch::test_dir("machine-off");
    let mut c = Collector::new(&dir);
    steps(&mut c, 0, 3, "2026-12-01T10:00:00Z");
    std::fs::write(dir.join("machine.json"), "{\"later\":1}").unwrap();
    assert!(turn(&dir, false).unwrap().contains("no longer"));
    let r = c.step(|| panic!("read"));
    assert_eq!((r.recording, r.load.is_none()), (Recording::Off, true));
    assert_eq!(lines(&dir)[0].all().work, 10., "what it had is kept");
    assert_eq!(collect::recording(&dir), Recording::Off);
    assert!(c.step(|| panic!("read")).missing.is_empty());
    let on = turn(&dir, true).unwrap();
    assert!(on.contains("reads the load"));
    let text = std::fs::read_to_string(dir.join("machine.json")).unwrap();
    assert_eq!(text, "{\"later\":1,\"read\":true}\n");
    // It let go of the records, too: another may take them.
    assert_eq!(collect::recording(&dir), Recording::No);
    let r = steps(&mut c, 100, 1, "2026-12-01T10:01:40Z");
    assert_eq!((r.recording, r.load.is_none()), (Recording::Here, true));
}

#[test]
fn a_start_takes_out_what_is_too_old() {
    let dir = crate::scratch::test_dir("machine-old");
    for at in ["2026-08-01T10:00:00Z", "2026-11-30T10:00:00Z"] {
        stretch::append(&dir, &built(time(at), 600., 0., 0.)).unwrap();
    }
    let r = steps(&mut Collector::new(&dir), 0, 1, "2026-12-01T10:00:00Z");
    assert_eq!(lines(&dir).len(), 1);
    assert_eq!(r.report.computer.stretches, 1);
}

#[test]
fn a_line_that_could_not_be_added_is_named_though_the_rest_is_read() {
    let dir = crate::scratch::test_dir("machine-locked");
    let path = dir.join(stretch::FILE);
    std::fs::write(&path, "").unwrap();
    let mut c = Collector::new(&dir);
    steps(&mut c, 0, 120, "2026-12-01T10:00:00Z");
    let free = std::fs::metadata(&path).unwrap().permissions();
    let mut kept = free.clone();
    kept.set_readonly(true);
    std::fs::set_permissions(&path, kept).unwrap();
    let r = steps(&mut c, 600, 2, "2026-12-01T10:10:00Z");
    std::fs::set_permissions(&path, free).unwrap();
    assert!(
        r.missing["records"].contains(stretch::FILE),
        "{:?}",
        r.missing
    );
}

#[test]
fn records_that_cannot_be_written_are_named() {
    let dir = crate::scratch::test_dir("machine-full");
    let mut c = Collector::new(&dir);
    std::fs::create_dir(dir.join(stretch::FILE)).unwrap();
    let r = steps(&mut c, 0, 1, "2026-12-01T10:00:00Z");
    assert!(
        r.missing["records"].contains(stretch::FILE),
        "{:?}",
        r.missing
    );
    std::fs::remove_dir(dir.join(stretch::FILE)).unwrap();
    let r = steps(&mut c, 5, 121, "2026-12-01T10:00:05Z");
    assert!(!r.missing.contains_key("records"));
}

#[test]
fn a_slow_reading_makes_the_next_ones_seldom() {
    let ms = Duration::from_millis;
    assert_eq!(wait(ms(1)), ms(5000));
    assert_eq!(wait(ms(40)), ms(6000));
    assert_eq!(wait(ms(9000)), ms(30_000));
}

#[test]
fn before_the_start_there_is_an_empty_reading() {
    let r = reading();
    assert_eq!((r.recording, r.at), (Recording::No, None));
    leave();
}

// What the command says.

#[test]
fn the_command_shows_grades_reasons_and_help() {
    let load = with(|l| {
        l.short.memory = Some(true);
        l.waiting = None;
        l.disks.clear();
    });
    let mut missing = Missing::new();
    missing.insert("disks", "none was found".into());
    let r = report(&many(2000, 84.));
    let text = text::text(&r, Some(&load), &missing, Recording::No);
    for part in [
        "Computer B: memory is short 14% of working time\n  mostly by the agents' own need\n",
        "  between 13% and 16%, by 2000 stretches of working time in 14 days\n",
        "  memory     B: memory is short 14%",
        "  disk       AAA: nothing was short",
        "  builds     B: memory is short 14%",
        "  other programs  processor   0%",
        "What would help\n  memory is short",
        "50% of 10 cores, - threads wait\n",
        "back 0 kB/s  short\n",
        "  disk       -\n",
        "  Ethernet   in 1 kB/s, out 1 kB/s, of 1000 Mbit/s\n",
        "  Claude 10  builds  4.00 cores",
        "  other programs  1.00 cores",
        "Not read\n  disks: none was found\n",
        "nobody records now",
    ] {
        assert!(text.contains(part), "{part}\n---\n{text}");
    }
    let few = text::text(&report(&many(12, 0.)), None, &missing, Recording::Here);
    assert!(few.starts_with("Computer: measuring, 12 of 30\n"), "{few}");
    assert!(!few.contains("nobody records"));
}

#[test]
fn the_document_has_what_a_comparison_needs() {
    let at = time("2026-12-20T12:00:00Z");
    let r = report(&many(40, 84.));
    let load = with(|l| l.disks[0].busy = None);
    let doc = text::document(at, &r, Some(&load), &Missing::new(), Recording::Here);
    assert_eq!(doc["schema"], 1);
    assert_eq!(doc["computer"]["cores"], 10);
    assert_eq!(doc["computer"]["disks"][0]["solid"], true);
    assert_eq!(doc["grade"]["grade"]["weakest"], "memory");
    assert_eq!(doc["grade"]["grade"]["middle"], "B");
    assert_eq!(doc["work"]["build"]["stretches"], 40);
    assert_eq!(doc["resources"]["disk"]["grade"]["middle"], "AAA");
    assert!(doc["now"]["disks"][0]["busy"].is_null(), "not 0");
    assert_eq!(doc["now"]["trees"][0]["cores"], 4.);
    assert_eq!(doc["recording"], "here");
    assert_eq!(doc["rules"].as_object().unwrap().len(), RULES.len());
    let few = report(&many(3, 0.));
    let doc = text::document(at, &few, None, &Missing::new(), Recording::No);
    assert!(doc["grade"]["grade"].is_null() && doc["now"].is_null());
    let missing = Missing::from([("disks", "none".to_owned())]);
    let doc = text::document(at, &few, None, &missing, Recording::No);
    assert_eq!(doc["missing"]["disks"], "none");
}

#[test]
fn a_panel_finds_why_a_resource_shows_a_dash() {
    let mut all = Missing::new();
    assert_eq!(Resource::Disk.missing(&all), None);
    all.insert("disks", "no counters".into());
    all.insert("memory promised", "refused".into());
    assert_eq!(Resource::Disk.missing(&all), Some("no counters"));
    assert_eq!(Resource::Memory.missing(&all), Some("refused"));
    assert_eq!(Resource::Network.missing(&all), None);
}
