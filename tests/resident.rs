// SPDX-License-Identifier: BSD-3-Clause
//! The built program as a resident of a scratch state folder, with a made-up
//! relay: its window closes and comes back, and only quitting ends it.
use aeon::resident::{Bye, Door, Ear, Line, Message, RESIDENT, connect, send};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

/// Only a test that fails waits this long.
const LIMIT: Duration = Duration::from_secs(60);

/// The resident of `root`, which shows made-up processes and reads nothing of
/// the account that runs the test.
fn resident(root: &Path) -> Command {
    aeon(root, &[RESIDENT, "classic"])
}

/// The built program with `root` for all that it would read of the account.
fn aeon(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_aeon"));
    command
        .args(args)
        .env("AEON_HISTORY_DIR", root)
        .env("AEON_HOME", root)
        .envs(["USERPROFILE", "HOME"].map(|home| (home, root)))
        .envs(["CODEX_HOME", "CLAUDE_CONFIG_DIR", "GEMINI_CLI_HOME"].map(|home| (home, root)))
        .env("TERM", "xterm-256color")
        .env(
            "AEON_PROCESS_SNAPSHOT",
            r#"[[7,null,50,"codex",1048576],[8,null,50,"grok",0]]"#,
        )
        .env_remove("AEON_RUN_ID")
        .env_remove("AEON_FEEDBACK_AGENT")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// A resident that also a test that fails leaves not running.
struct Running(std::process::Child);

impl Running {
    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        self.0.try_wait()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A made-up relay: its line, and what the resident says on it.
struct Relay {
    line: Arc<dyn Line>,
    said: Receiver<Message>,
}

impl Relay {
    /// Connected to the resident of `root` once it listens, and welcomed.
    fn new(root: &Path) -> Self {
        let end = Instant::now() + LIMIT;
        let line: Arc<dyn Line> = loop {
            match connect(root) {
                Ok(line) => break Arc::new(line),
                Err(why) if Instant::now() >= end => panic!("no resident: {why}"),
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        };
        let (say, said) = channel();
        let heard = line.clone();
        std::thread::spawn(move || {
            while let Ok(message) = Message::read(&mut Ear(&*heard)) {
                if say.send(message).is_err() {
                    return;
                }
            }
        });
        let relay = Self { line, said };
        match relay.next() {
            Some(Message::Welcome {
                version, panels, ..
            }) => assert_eq!(
                (version.as_str(), panels),
                (env!("CARGO_PKG_VERSION"), false)
            ),
            other => panic!("no welcome: {other:?}"),
        }
        relay
    }

    /// None: the line ended.
    fn next(&self) -> Option<Message> {
        use std::sync::mpsc::RecvTimeoutError::{Disconnected, Timeout};
        match self.said.recv_timeout(LIMIT) {
            Ok(message) => Some(message),
            Err(Disconnected) => None,
            Err(Timeout) => panic!("the resident says nothing"),
        }
    }

    fn take(&self) {
        let take = Message::Take {
            size: (100, 30),
            delay: 0,
        };
        send(&*self.line, &take).unwrap();
    }

    /// What is drawn from now until all of `words` are in it.
    fn drawn(&self, words: &[&str]) -> String {
        let mut text = String::new();
        while !words.iter().all(|word| text.contains(word)) {
            match self.next() {
                Some(Message::Output(bytes)) => text.push_str(&String::from_utf8_lossy(&bytes)),
                other => panic!("{other:?} after {text:?}"),
            }
        }
        text
    }
}

/// What every frame has, so only a whole frame has it after the first.
const BAR: [&str; 3] = ["F1", "F10", "Quit"];

#[test]
fn a_resident_outlives_its_window_and_ends_when_it_is_quit() {
    let dir = aeon::scratch::test_dir("resident");
    let root: &Path = &dir;
    let mut child = Running(resident(root).spawn().unwrap());
    let first = Relay::new(root);
    first.take();
    first.drawn(&BAR);
    // The window closes without a word.
    first.line.close();
    drop(first);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(child.try_wait().unwrap(), None, "the resident ended");
    // A second resident of the same folder gives way to the living one.
    let second = resident(root).status().unwrap();
    assert!(!second.success());
    // A window of the same size comes back and is shown all of the frame.
    let back = Relay::new(root);
    back.take();
    back.drawn(&BAR);
    // Another window takes it: the one that had it is told and let go.
    let other = Relay::new(root);
    other.take();
    loop {
        match back.next() {
            Some(Message::Output(_)) => {}
            Some(Message::Bye(Bye::Taken)) => break,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(back.next(), None);
    other.drawn(&BAR);
    assert_eq!(child.try_wait().unwrap(), None, "the resident ended");
    // `q` quits, as in the view of one process.
    send(&*other.line, &Message::Input(b"q".to_vec())).unwrap();
    loop {
        match other.next() {
            Some(Message::Output(_)) => {}
            Some(Message::Bye(Bye::Quit)) => break,
            other => panic!("{other:?}"),
        }
    }
    let end = Instant::now() + LIMIT;
    let status = loop {
        match child.try_wait().unwrap() {
            Some(status) => break status,
            None if Instant::now() >= end => {
                panic!("the resident is still there");
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    assert!(status.success(), "{status}");
    // Nothing listens any more, and nothing of it is left.
    assert!(connect(root).is_err());
    assert!(!root.join("resident").join("top.sock").exists());

    // The command line ends one, too, and says when there is none.
    let quit = || {
        let mut command = aeon(root, &["top", "--quit"]);
        let out = command.stdout(Stdio::piped()).output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(quit().trim(), "Aeon is not running in the background");
    let mut child = Running(resident(root).spawn().unwrap());
    let window = Relay::new(root);
    window.take();
    window.drawn(&BAR);
    assert_eq!(quit().trim(), "Aeon in the background has ended");
    let end = Instant::now() + LIMIT;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= end {
            panic!("the resident is still there");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_living_resident_keeps_its_door_and_a_dead_ones_leftover_is_cleared() {
    let dir = aeon::scratch::test_dir("resident-door");
    let root: &Path = &dir;
    let living = Door::open(root).unwrap();
    // Two starts at once: the second finds the first and gets nothing.
    assert!(Door::open(root).is_err());
    assert!(Door::open(root).is_err());
    // And it took nothing from the first: a relay still reaches it.
    let reached = connect(root);
    assert!(reached.is_ok(), "{:?}", reached.err());
    drop(reached);
    // Who called and left before an answer does not keep the next one out.
    let mut living = living;
    let caller = std::thread::spawn({
        let root = root.to_owned();
        move || {
            let end = Instant::now() + LIMIT;
            loop {
                if let Ok(line) = connect(&root)
                    && let Ok(Message::Quit) = Message::read(&mut Ear(&line))
                {
                    return;
                }
                assert!(Instant::now() < end, "nobody answers");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    });
    let end = Instant::now() + LIMIT;
    while !caller.is_finished() {
        assert!(Instant::now() < end, "nobody is let in");
        if let Ok(line) = living.accept() {
            // The one that left takes no message.
            let _ = send(&line, &Message::Quit);
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    caller.join().unwrap();
    // It dies. What it left does not keep the next one out.
    drop(living);
    let next = Door::open(root).unwrap();
    assert!(connect(root).is_ok());
    drop(next);
}
