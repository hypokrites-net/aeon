// SPDX-License-Identifier: BSD-3-Clause
//! Signal integration tests, study items 10-15 (T1502). They start the
//! fixture binary (`src/bin/fixture.rs`) and nothing else: no agent CLI, no
//! network beyond liminal-net's local transport. They never run in the
//! normal suite; run them by hand:
//!
//! ```text
//! AEON_INTEGRATION=1 cargo test --lib run::os_tests -- --ignored --test-threads=1
//! ```
//!
//! Item 16 (Ctrl+Break through a console helper) is exploratory and stays
//! manual.
use super::*;
use std::time::Duration;

/// Whether the opt-in is set; the tests return early without it.
fn enabled() -> bool {
    let on = std::env::var("AEON_INTEGRATION").is_ok_and(|v| v == "1");
    if !on {
        eprintln!("skipped: set AEON_INTEGRATION=1 to run the signal integration tests");
    }
    on
}

/// The fixture binary in the target folder above the test binary.
fn fixture() -> PathBuf {
    let name = format!("fixture{}", std::env::consts::EXE_SUFFIX);
    let exe = std::env::current_exe().unwrap();
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(&name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| panic!("build the fixture first: cargo build --bin fixture"))
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "aeon-os-{name}-{}-{}",
        std::process::id(),
        supervise::generation()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The fixture started as `aeon run` starts an agent, in its tree.
fn launch(run_id: &str, args: &[&std::ffi::OsStr]) -> (Child, host::Tree) {
    let launch = host::Launch::prepare(run_id).unwrap();
    let mut cmd = Command::new(fixture());
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    launch.apply(&mut cmd);
    let child = cmd.spawn().unwrap();
    let tree = launch.contain(&child).unwrap();
    (child, tree)
}

fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !ok() {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(target_os = "linux")]
fn beat(dir: &Path, name: &str) -> u64 {
    std::fs::read_to_string(dir.join(format!("{name}.beat")))
        .ok()
        .and_then(|t| t.trim().parse().ok())
        .unwrap_or(0)
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;

    const FAMILY: [&str; 3] = ["root", "kid", "grandkid"];

    fn pid(dir: &Path, name: &str) -> u32 {
        std::fs::read_to_string(dir.join(format!("{name}.pid")))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    /// Alive: present and neither a zombie nor dead.
    fn alive(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|t| {
            let state = t
                .rsplit_once(')')
                .and_then(|(_, r)| r.trim().chars().next());
            !matches!(state, Some('Z' | 'X') | None)
        })
    }

    fn family(name: &str) -> (PathBuf, Child, host::Tree, Vec<u32>) {
        let dir = scratch(name);
        let (child, mut tree) = launch(name, &["family".as_ref(), dir.as_os_str()]);
        wait_for("three beats", || FAMILY.iter().all(|n| beat(&dir, n) > 0));
        let pids: Vec<u32> = FAMILY.iter().map(|n| pid(&dir, n)).collect();
        // The grandchild left the group: only the tree's walk finds it.
        tree.sample().unwrap();
        (dir, child, tree, pids)
    }

    fn reap(mut child: Child, tree: host::Tree, pids: &[u32]) {
        drop(tree);
        let _ = child.wait();
        wait_for("no survivor", || pids.iter().all(|p| !alive(*p)));
    }

    /// Item 10: freeze, thaw, TERM and kill each reach the shell, its child
    /// and a `setsid` grandchild; no survivor.
    #[test]
    #[ignore = "starts processes: AEON_INTEGRATION=1, run by hand"]
    fn item10_every_control_reaches_a_setsid_grandchild() {
        if !enabled() {
            return;
        }
        let (dir, child, tree, pids) = family("item10");
        eprintln!("tree: {}", tree.label());
        let how = tree.pause().unwrap();
        thread::sleep(Duration::from_millis(400));
        let frozen: Vec<u64> = FAMILY.iter().map(|n| beat(&dir, n)).collect();
        thread::sleep(Duration::from_millis(700));
        let later: Vec<u64> = FAMILY.iter().map(|n| beat(&dir, n)).collect();
        assert_eq!(frozen, later, "paused by {how}: no beat moves");
        tree.resume().unwrap();
        wait_for("every beat moves again", || {
            FAMILY.iter().zip(&later).all(|(n, b)| beat(&dir, n) > *b)
        });
        tree.graceful().unwrap();
        wait_for("TERM reaches all three", || pids.iter().all(|p| !alive(*p)));
        reap(child, tree, &pids);

        let (_, child, tree, pids) = family("item10k");
        tree.kill().unwrap();
        wait_for("KILL reaches all three", || pids.iter().all(|p| !alive(*p)));
        reap(child, tree, &pids);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Item 11: the wrapper's output closed early (EPIPE, SIGPIPE) does not
    /// signal the tree.
    #[test]
    #[ignore = "starts processes: AEON_INTEGRATION=1, run by hand"]
    fn item11_a_closed_output_does_not_signal_the_tree() {
        if !enabled() {
            return;
        }
        let guard = host::StopGuard::arm().unwrap();
        let (dir, child, tree, pids) = family("item11");
        let (reader, mut writer) = std::io::pipe().unwrap();
        drop(reader);
        assert!(writer.write_all(b"x").is_err(), "the closed pipe fails");
        thread::sleep(Duration::from_millis(300));
        assert!(!host::stop_requested());
        assert!(host::take_received().is_empty(), "PIPE is never caught");
        let before: Vec<u64> = FAMILY.iter().map(|n| beat(&dir, n)).collect();
        wait_for("the tree keeps beating", || {
            FAMILY.iter().zip(&before).all(|(n, b)| beat(&dir, n) > *b)
        });
        assert!(pids.iter().all(|p| alive(*p)));
        tree.kill().unwrap();
        reap(child, tree, &pids);
        drop(guard);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Item 13: the root's pid is pinned from spawn; after it ended, a kill
    /// through the pin reaches nothing, whatever now holds the number.
    #[test]
    #[ignore = "starts processes: AEON_INTEGRATION=1, run by hand"]
    fn item13_a_reused_root_pid_is_never_signalled() {
        if !enabled() {
            return;
        }
        let signals = crate::signals::client().unwrap();
        let mut child = Command::new(fixture())
            .arg("say")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pinned = signals.pin(child.id()).unwrap();
        assert!(pinned.is_guarded(), "this kernel has pidfds");
        let _ = child.wait();
        let outcome = signals.send_pinned(
            &pinned,
            crate::signals::Signal::KILL,
            &liminal_net::signals::SendOptions::default(),
        );
        assert_eq!(outcome, crate::signals::Outcome::NoSuchTarget);

        // The wrapper's own tree: its kill after the root was reaped.
        let (mut child, tree) = launch("item13", &["say".as_ref()]);
        let _ = child.wait();
        tree.kill().unwrap();
        drop(tree);
    }
}

/// Item 12: a burst of 50 USR1 to the run object; every one accepted is
/// one fire and one `written` row. Runs on every OS.
#[test]
#[ignore = "integration: AEON_INTEGRATION=1, run by hand"]
fn item12_a_burst_of_usr1_is_one_row_each() {
    if !enabled() {
        return;
    }
    use crate::signals::{Outcome, Signal, SignalTarget};
    let scratch = crate::signals::testing::Scratch::new();
    let (tx, rx) = std::sync::mpsc::channel();
    let name = control::object_name(supervise::generation());
    let _run = crate::signals::Listener::object(
        scratch.client(),
        &name,
        |f| control::admit(f.signal, f.sender, |_| false),
        move |f| {
            let _ = tx.send(control::Request::from_fire(&f, control::Via::Object));
        },
    )
    .unwrap();
    let sender = scratch.client();
    let to = SignalTarget::Object(name);
    let accepted = (0..50)
        .filter(|_| {
            let options = liminal_net::signals::SendOptions {
                id: Some(liminal_net::signals::SendOptions::new_id()),
                value: None,
            };
            sender.send_with(&to, Signal::USR1, &options) == Outcome::Delivered(1)
        })
        .count();
    assert_eq!(accepted, 50);
    struct Untouched;
    impl control::Tree for Untouched {
        fn pause(&mut self) -> io::Result<&'static str> {
            panic!("touched")
        }
        fn resume(&mut self) -> io::Result<&'static str> {
            panic!("touched")
        }
        fn kill(&mut self) -> io::Result<()> {
            panic!("touched")
        }
    }
    let mut state = control::State::default();
    let mut rows = 0;
    while let Ok(req) = rx.recv_timeout(Duration::from_secs(2)) {
        let (effect, row) = state.handle(&req, &mut Untouched, |_| false, 0);
        assert!(effect.checkpoint);
        assert_eq!(row["outcome"], "written");
        rows += 1;
    }
    assert_eq!(rows, accepted);
}

#[cfg(windows)]
mod windows {
    use super::*;

    fn cpu(tree: &mut host::Tree) -> u64 {
        tree.sample().unwrap().cpu_ms
    }

    /// Item 14: a fixture that keeps starting threads, in the job: suspended
    /// its CPU time stands still, resumed it moves; kill empties the job.
    #[test]
    #[ignore = "starts processes: AEON_INTEGRATION=1, run by hand"]
    fn item14_suspend_resume_and_kill_the_job() {
        if !enabled() {
            return;
        }
        let (mut child, mut tree) = launch("item14", &["spin".as_ref()]);
        assert_eq!(tree.label(), "windows-job");
        thread::sleep(Duration::from_millis(500));
        for round in 0..5 {
            tree.pause().unwrap();
            // Threads already running finish nothing while suspended.
            thread::sleep(Duration::from_millis(200));
            let a = cpu(&mut tree);
            thread::sleep(Duration::from_millis(800));
            let b = cpu(&mut tree);
            assert!(
                b - a <= 16,
                "round {round}: CPU moved {a} -> {b} while paused"
            );
            tree.resume().unwrap();
            thread::sleep(Duration::from_millis(500));
            let c = cpu(&mut tree);
            assert!(c > b, "round {round}: CPU flat {b} -> {c} after resume");
        }
        tree.kill().unwrap();
        let _ = child.wait();
        wait_for("an empty job", || tree.sample().unwrap().live.is_empty());
    }

    fn shutdown_of(args: &[&std::ffi::OsStr], name: &str) -> (String, Duration) {
        let dir = scratch(name);
        let (mut child, mut tree) = launch(name, args);
        thread::sleep(Duration::from_millis(500));
        let path = dir.join("actions.jsonl");
        let mut actions = log::ActionLog::create(&path, name).unwrap();
        let start = Instant::now();
        // The clock runs 15 times fast: the 30 s grace takes 2 s.
        stream::shutdown(
            &mut OwnedTree {
                tree: &mut tree,
                child: &mut child,
            },
            &mut actions,
            Some("test"),
            || start.elapsed() * 15,
            || thread::sleep(Duration::from_millis(50)),
        )
        .unwrap();
        let took = start.elapsed();
        drop(actions);
        let text = std::fs::read_to_string(&path).unwrap();
        let outcome = text
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .find(|v| v["type"] == "stop")
            .and_then(|v| v["outcome"].as_str().map(String::from))
            .unwrap_or_default();
        let _ = child.wait();
        drop(tree);
        let _ = std::fs::remove_dir_all(dir);
        (outcome, took)
    }

    /// Item 15: a fixture that polls `AEON_STOP_FILE` exits inside the
    /// grace; one that does not is killed at the grace.
    #[test]
    #[ignore = "starts processes: AEON_INTEGRATION=1, run by hand"]
    fn item15_the_stop_file_and_the_grace() {
        if !enabled() {
            return;
        }
        let (outcome, took) = shutdown_of(&["poll-stop".as_ref()], "item15p");
        assert_eq!(outcome, "graceful");
        assert!(took < Duration::from_millis(1500), "{took:?}");
        let (outcome, took) = shutdown_of(&["spin".as_ref()], "item15s");
        assert_eq!(outcome, "forced_after_grace");
        assert!(took >= Duration::from_secs(2), "{took:?}");
    }
}
