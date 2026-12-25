// SPDX-License-Identifier: BSD-3-Clause
//! On the made-up process table of the acts: nothing real is slowed.
use super::super::acts::{
    Deed,
    tests::{AGENT, some},
};
use super::*;

#[test]
fn a_tree_is_slowed_whole_and_gets_back_what_it_had() {
    let mut made = some();
    made.before = Level::Low;
    let done = made.does(Deed::Slow(25), &AGENT).unwrap();
    let text = "T1 by Codex: slow, at most 25% of the processor; memory not set";
    assert_eq!(done, text);
    assert_eq!(
        made.log,
        ["Idle [10, 11, 12]", "cap 10 Some(25) [10, 11, 12]"]
    );
    // Another share keeps what was there first.
    made.before = Level::Idle;
    made.does(Deed::Slow(50), &AGENT).unwrap();
    let is = &made.slowed;
    assert_eq!((is.len(), is[0].before, is[0].cpu), (1, Level::Low, 50));
    let done = made.does(Deed::FullSpeed, &AGENT).unwrap();
    let text = "T1 by Codex: full speed again, priority Low; memory not set";
    assert_eq!(done, text);
    assert_eq!(made.log, ["cap 10 None [10, 11, 12]", "Low [10, 11, 12]"]);
    assert!(made.slowed.is_empty());
    let why = made.does(Deed::FullSpeed, &AGENT).unwrap_err();
    assert_eq!(why, "T1 by Codex not at full speed: it is not slow");
    assert!(made.log.is_empty());
}

#[test]
fn what_starts_meanwhile_is_slowed_too() {
    let mut made = some();
    made.late = vec![(20, 12)];
    made.does(Deed::Slow(25), &AGENT).unwrap();
    assert_eq!(made.log[2], "Idle [10, 11, 12, 20]");
    assert_eq!(made.log.len(), 4);
    let pids: Vec<_> = made.slowed[0].processes.iter().map(|p| p.0).collect();
    assert_eq!(pids, [10, 11, 12, 20]);
}

#[test]
fn what_the_system_refuses_is_named_and_the_rest_stands() {
    let mut made = some();
    made.no_cap = true;
    let done = made.does(Deed::Slow(25), &AGENT).unwrap();
    assert!(done.contains("slow by priority alone"), "{done}");
    assert!(done.ends_with("no processor cap: refused"), "{done}");
    // A cap that can't be lifted now keeps its way back.
    let why = made.does(Deed::FullSpeed, &AGENT).unwrap_err();
    assert!(why.ends_with(": refused") && made.log.is_empty(), "{why}");
    assert_eq!(made.slowed.len(), 1);

    let mut made = some();
    made.no_rank = true;
    let done = made.does(Deed::Slow(25), &AGENT).unwrap();
    assert!(done.contains("at most 25%") && done.contains("priority not set"));
    let mut made = some();
    (made.no_cap, made.no_rank) = (true, true);
    let why = made.does(Deed::Slow(25), &AGENT).unwrap_err();
    assert!(
        why.contains("no rights") && why.contains("refused"),
        "{why}"
    );
    assert!(made.slowed.is_empty());
}

#[test]
fn what_runs_in_wsl_is_said_to_keep_its_speed() {
    let mut made = some();
    let quiet = made.does(Deed::Slow(25), &AGENT).unwrap();
    assert!(!quiet.contains("WSL"));
    made.m.procs.get_mut(&12).unwrap().name = "wsl.exe".into();
    let done = made.does(Deed::Slow(25), &AGENT).unwrap();
    assert!(
        done.ends_with("; what it runs in WSL keeps its speed"),
        "{done}"
    );
}

#[test]
fn a_later_aeon_reads_what_was_there_and_the_file_goes_with_the_task() {
    let state = crate::scratch::test_dir("slow");
    let is = |pid| Slowed {
        key: (pid, 5),
        before: Level::High,
        cpu: 40,
        processes: vec![(pid, 5), (pid + 1, 6)],
    };
    assert!(all(&state, |_| true).is_empty());
    keep(&state, &is(10)).unwrap();
    keep(&state, &is(20)).unwrap();
    let mut both = all(&state, |_| true);
    both.sort_by_key(|s| s.key);
    assert_eq!(both, [is(10), is(20)]);
    // One process of 20 is enough; 10 has none left.
    assert_eq!(all(&state, |p| p == (21, 6)), [is(20)]);
    assert_eq!(all(&state, |_| true), [is(20)]);
    // Numbers count from the start of the machine on Linux.
    assert_eq!(Slowed::read(&is(20).json("a"), "b"), None);
    forget(&state, (20, 5)).unwrap();
    forget(&state, (20, 5)).unwrap();
    assert!(all(&state, |_| true).is_empty());
}
