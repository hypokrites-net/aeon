// SPDX-License-Identifier: BSD-3-Clause
use aeon::{Lifetime, git::*};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    time::Duration,
};

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const C: &str = "cccccccccccccccccccccccccccccccccccccccc";
const WINDOW: Window = Window {
    week: 100,
    day: 200,
    stop: 300,
};

#[derive(Default)]
struct Replay {
    status: String,
    diff: String,
    branch: String,
    main: String,
    calls: RefCell<Vec<Query>>,
}
impl Git for Replay {
    fn common(&self, tree: &Path) -> io::Result<PathBuf> {
        match tree.to_str().unwrap() {
            "unsafe" => Err(io::ErrorKind::PermissionDenied.into()),
            "other" => Ok("other.git".into()),
            _ => Ok("repo.git".into()),
        }
    }
    fn read(&self, _: &Path, q: Query) -> io::Result<Vec<u8>> {
        self.calls.borrow_mut().push(q);
        Ok(match q {
            Query::Status => &self.status,
            Query::Diff | Query::EmptyTree => &self.diff,
            Query::Branch => &self.branch,
            Query::Main(start) => {
                assert_eq!(start, 100);
                &self.main
            }
        }
        .as_bytes()
        .to_vec())
    }
}
fn status(head: &str, branch: &str) -> String {
    format!("# branch.oid {head}\0# branch.head {branch}\0")
}
fn fixture() -> Replay {
    Replay {
        status: status(A, "topic"),
        diff: "8\t2\tsrc/lib.rs\0".into(),
        branch: format!("@{A} 250\0fix\n\nCoded-By: Codex\n\0\n10\t1\tx\0"),
        ..Replay::default()
    }
}
fn poll(state: &mut Accounting, g: &Replay, t: u64) -> Work {
    let writers = [1, 2]
        .map(|pid| Lifetime {
            boot: 1,
            pid,
            start: 4,
        })
        .into();
    state
        .refresh(
            g,
            &BTreeMap::from([("tree".into(), writers)]),
            None,
            Duration::from_secs(t),
            WINDOW,
        )
        .trees
        .remove(Path::new("tree"))
        .unwrap()
}

#[test]
fn net_snapshot_and_resets() {
    let mut state = Accounting::default();
    let mut g = fixture();
    g.status.push_str("? file\0");
    let first = poll(&mut state, &g, 0);
    assert!(first.initial.untracked);
    assert_eq!(first.writer, Writer::Shared);
    assert_eq!(first.committed.by_agent["Codex"].added, 10);
    g.calls.borrow_mut().clear();
    g.diff = "3\t1\tsrc/lib.rs\0".into();
    assert_eq!(poll(&mut state, &g, 4).current, first.current);
    assert!(g.calls.borrow().is_empty());
    for t in [5, 10] {
        let work = poll(&mut state, &g, t);
        assert_eq!(work.initial.lines.added, 8);
        assert_eq!(work.current.lines.added, 3);
    }
    g.status = status(A, "new");
    assert_eq!(poll(&mut state, &g, 15).initial.lines.added, 3);
    g.status = status(B, "new");
    g.diff.clear();
    assert_eq!(poll(&mut state, &g, 20).initial, Dirt::default());
}

#[test]
fn unborn_and_renames() {
    let mut g = fixture();
    g.status = status("(initial)", "topic");
    g.diff = "4\t1\t\0vendor/old\0tests/a\tb\nc\0-\t-\timage\0".into();
    let work = poll(&mut Accounting::default(), &g, 0);
    assert_eq!(
        work.current.lines,
        Lines {
            added: 4,
            removed: 1,
            tests_added: 4
        }
    );
    assert!(g.calls.borrow().contains(&Query::EmptyTree));
    assert!(!g.calls.borrow().contains(&Query::Branch));
}

#[test]
fn main_windows_and_rewrite() {
    let mut state = Accounting::default();
    let mut g = fixture();
    let old = format!("@{B} 100\0subject\n\0\n6\t3\tfile\0");
    g.main = format!(
        "{old}{old}@{C} 200\0title\n\nCoded-By: Grok\ncoded-by: Codex\n\0\n2\t1\t\0old\0tests/new\0@{A} 300\0title\0\n99\t0\tx\0"
    );
    let active = ["tree", "linked", "other", "unsafe"]
        .into_iter()
        .map(|s| (PathBuf::from(s), Default::default()))
        .collect();
    let frame = state.refresh(&g, &active, None, Duration::ZERO, WINDOW);
    assert!(frame.skipped.contains(Path::new("unsafe")));
    assert_eq!(frame.landed.len(), 2);
    assert_eq!(
        g.calls
            .borrow()
            .iter()
            .filter(|q| matches!(q, Query::Main(_)))
            .count(),
        2
    );
    for landed in frame.landed.values() {
        assert_eq!(landed.week.by_agent["Claude"].added, 6);
        assert!(landed.week.defaulted.contains(B));
        assert_eq!(landed.day.by_agent.len(), 1);
        assert_eq!(
            landed.day.by_agent["Codex"],
            Lines {
                added: 2,
                removed: 1,
                tests_added: 2
            }
        );
        assert!(landed.day.conflicting.contains(C));
    }
    g.main = old;
    let frame = state.refresh(&g, &active, None, Duration::from_secs(5), WINDOW);
    for landed in frame.landed.values() {
        assert!(landed.day.by_agent.is_empty());
        assert_eq!(landed.week.by_agent.len(), 1);
    }
}

#[test]
fn shared_repository_lands_once() {
    // Replay::common maps every tree except "other" and "unsafe" to repo.git.
    let mut g = fixture();
    g.main = format!("@{B} 250\0landed\n\nCoded-By: Grok\n\0\n7\t4\tsrc/a.rs\0");
    let one = BTreeMap::from([("tree".into(), Default::default())]);
    let single = Accounting::default().refresh(&g, &one, None, Duration::ZERO, WINDOW);
    assert_eq!(single.landed.len(), 1);
    let once = &single.landed[Path::new("repo.git")];
    assert_eq!(once.day.by_agent.len(), 1);
    assert_eq!(
        once.day.by_agent["Grok"],
        Lines {
            added: 7,
            removed: 4,
            tests_added: 0
        }
    );
    assert_eq!(once.week.by_agent["Grok"].added, 7);

    g.calls.borrow_mut().clear();
    let two = BTreeMap::from([
        ("linked".into(), Default::default()),
        ("tree".into(), Default::default()),
    ]);
    // A zero Main-cache window never counts as fresh, so only the per-frame
    // repository guard can stop the second Main read. If the guard is removed,
    // the count below becomes two.
    let frame = Accounting::default().refresh_with_cache(
        &g,
        &two,
        None,
        Duration::ZERO,
        WINDOW,
        Duration::ZERO,
    );
    assert_eq!(frame.trees.len(), 2);
    assert!(frame.skipped.is_empty());
    assert_eq!(frame.landed.len(), 1);
    let landed = &frame.landed[Path::new("repo.git")];
    assert_eq!(landed.day, once.day);
    assert_eq!(landed.week, once.week);
    assert_eq!(
        g.calls
            .borrow()
            .iter()
            .filter(|q| matches!(q, Query::Main(_)))
            .count(),
        1
    );
}

#[test]
fn planning_and_test_paths() {
    let mut g = fixture();
    g.main = format!("@{B} 250\0title\n\nCoded-By: Claude\n\0\n");
    for path in [
        "logs/a",
        "brief/a",
        "ledger/a",
        "Cargo.lock",
        "VENDOR/a",
        "a/third-party/x",
        "a/extern/x",
        "GO.SUM",
        "pnpm-lock.yaml",
        "bun.lockb",
        "a.log",
        "package-lock.json",
    ] {
        g.main.push_str(&format!("50\t0\t{path}\0"));
    }
    g.main.push_str(
        "1\t0\ttest_a.py\x002\t0\ta_test.c\x003\t0\ta.test.ts\x004\t0\ttest/a\x005\t1\tTests/x\0",
    );
    let active = BTreeMap::from([("tree".into(), Default::default())]);
    let frame = Accounting::default().refresh(
        &g,
        &active,
        Some(Path::new("repo.git")),
        Duration::ZERO,
        WINDOW,
    );
    let day = &frame.landed[Path::new("repo.git")].day;
    assert!(day.defaulted.is_empty());
    assert_eq!(
        day.by_agent["Claude"],
        Lines {
            added: 15,
            removed: 1,
            tests_added: 10
        }
    );
}

#[test]
fn incomplete_scan_is_a_gap() {
    let mut g = fixture();
    g.main = format!("@{B} 220\0body\0\n1\t1\t\0old\0");
    let active = BTreeMap::from([("tree".into(), Default::default())]);
    let frame = Accounting::default().refresh(&g, &active, None, Duration::ZERO, WINDOW);
    assert!(frame.landed.is_empty());
    assert_eq!(frame.skipped.len(), 1);
}

#[test]
fn failed_scans_are_debounced_and_retried() {
    let mut g = fixture();
    g.status.clear();
    let mut state = Accounting::default();
    let active = BTreeMap::from([("tree".into(), Default::default())]);
    for t in [0, 1] {
        assert_eq!(
            state
                .refresh(&g, &active, None, Duration::from_secs(t), WINDOW)
                .skipped
                .len(),
            1
        );
    }
    assert_eq!(g.calls.borrow().len(), 1);
    g.status = status(A, "main");
    g.main = "bad".into();
    for t in [5, 6] {
        assert_eq!(
            state
                .refresh(&g, &active, None, Duration::from_secs(t), WINDOW)
                .skipped
                .len(),
            1
        );
    }
    assert_eq!(
        g.calls
            .borrow()
            .iter()
            .filter(|q| matches!(q, Query::Main(_)))
            .count(),
        1
    );
    g.main.clear();
    assert!(
        state
            .refresh(&g, &active, None, Duration::from_secs(10), WINDOW)
            .skipped
            .is_empty()
    );
}

#[test]
fn brief_separates_observed_and_default_credit() {
    let mut g = fixture();
    g.branch = format!(
        "@{A} 201\0title\0\n1\t0\ta\0@{B} 202\0Coded-By: Claude\0\n2\t0\tb\0@{C} 203\0Coded-By: Other\0\n4\t0\tc\0"
    );
    let counts = poll(&mut Accounting::default(), &g, 0).committed;
    assert_eq!(counts.defaulted_lines.added, 1);
    assert_eq!(
        counts.brief_rows().map(|(name, l)| (name, l.added)),
        [("Claude", 3), ("Codex", 0), ("Grok", 0), ("Gemini-AG", 0)]
    );
}

#[test]
fn gemini_gpt_credit() {
    for name in ["Gemini-AG (Claude/GPT)", "Gemini-GPT"] {
        let mut g = fixture();
        g.branch = format!("@{A} 250\0fix\n\nCoded-By: {name}\n\0\n10\t1\tx\0");
        let counts = poll(&mut Accounting::default(), &g, 0).committed;
        assert_eq!(counts.by_agent["Gemini-GPT"].added, 10);
    }
}
