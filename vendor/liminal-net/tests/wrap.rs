//! The utility wrapper, with a fake child: no process is started, signals go over the in-process network.

mod common;

use common::{TempDir, quick};
use liminal_net::signals::{Backend, Signals};
use liminal_net::wrap::{Action, Child, STATUS_CONTROL_C_EXIT, SignalMap, Wrapper, exit_code};
use liminal_net::{Exit, Outcome, Signal, SignalTarget};
use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn client(dir: &TempDir) -> Signals {
    let ipc_dir = dir.path().join("ipc");
    let key = liminal_net::key::load_or_create(&ipc_dir).unwrap();
    Signals::with(ipc_dir, key, dir.path().join("scope"), quick(), Backend::Network).unwrap()
}

/// A child that records each action; it ends as its flags say.
#[derive(Clone, Default)]
struct Fake {
    pid: u32,
    acts: Arc<Mutex<Vec<Action>>>,
    ended: Arc<Mutex<Option<Exit>>>,
    dies_on_int: bool,
    closes_with: Option<i32>,
    native: bool,
}

impl Child for Fake {
    fn pid(&self) -> u32 {
        self.pid
    }
    fn pgid(&self) -> u32 {
        self.pid
    }
    fn try_wait(&mut self) -> io::Result<Option<Exit>> {
        Ok(*self.ended.lock().unwrap())
    }
    fn act(&mut self, action: &Action) -> io::Result<()> {
        self.acts.lock().unwrap().push(action.clone());
        let end = match action {
            Action::Kill => Some(Exit::Code(0x4000_0000)),
            Action::CtrlC if self.dies_on_int => Some(Exit::Code(STATUS_CONTROL_C_EXIT as i32)),
            Action::Graceful => self.closes_with.map(Exit::Code),
            Action::Native(s) if *s == Signal::TERM => Some(Exit::Signaled(*s)),
            _ => None,
        };
        if end.is_some() {
            *self.ended.lock().unwrap() = end;
        }
        Ok(())
    }
    fn native_signals(&self) -> bool {
        self.native
    }
}

fn run(dir: &TempDir, fake: Fake, map: SignalMap, send: &[Signal]) -> (Exit, Vec<Action>, Option<Exit>) {
    let signals = client(dir);
    let wrapper = Wrapper::new(&signals, fake.clone(), map)
        .unwrap()
        .poll(Duration::from_millis(10));
    let worker = std::thread::spawn(move || wrapper.run().unwrap());
    let sender = client(dir);
    let target = SignalTarget::Pid(fake.pid);
    for &s in send {
        assert_eq!(sender.send(&target, s), Outcome::Delivered(1));
    }
    // a wrapper that never ends its child is a failure, not a hang
    let deadline = Instant::now() + Duration::from_secs(5);
    while !worker.is_finished() {
        assert!(Instant::now() < deadline, "the wrapper did not end the child");
        std::thread::sleep(Duration::from_millis(5));
    }
    let done = worker.join().unwrap();
    let exit = done.exit;
    let status = sender.status(&target).ok().flatten();
    drop(done.handle);
    drop(signals);
    (exit, fake.acts.lock().unwrap().clone(), status)
}

#[test]
fn the_map_format() {
    let map = SignalMap::parse(
        "# a map\n grace = 250ms\nUSR1 = run echo hi # comment\nSIGUSR2 = stdin reload\\n\nWINCH = ignore\nHUP = kill\nHUP = default\nINT = break\n",
    )
    .unwrap();
    assert_eq!(map.grace, Duration::from_millis(250));
    assert_eq!(map.plan(Signal::USR1), Action::Run("echo hi".into()));
    assert_eq!(map.plan(Signal::USR2), Action::Stdin(b"reload\n".to_vec()));
    assert_eq!(map.plan(Signal::WINCH), Action::Ignore);
    assert_eq!(map.plan(Signal::HUP), Action::Graceful);
    assert_eq!(map.plan(Signal::INT), Action::CtrlBreak);
    assert!(map.wants_stdin());
    assert!(!SignalMap::default().wants_stdin());
    assert_eq!(SignalMap::parse("grace = 2s").unwrap().grace, Duration::from_secs(2));
    assert_eq!(SignalMap::parse("grace = 40").unwrap().grace, Duration::from_millis(40));
    assert_eq!(
        SignalMap::parse("USR1 = stdin a#b").unwrap().plan(Signal::USR1),
        Action::Stdin(b"a#b".to_vec())
    );
    for bad in [
        "KILL = ignore",
        "STOP = ignore",
        "CONT = run x",
        "NOPE = ignore",
        "USR1 = frob",
        "USR1",
        "USR1 = run",
    ] {
        assert!(SignalMap::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn windows_defaults() {
    let map = SignalMap::default();
    assert_eq!(map.grace, Duration::from_secs(5));
    let cases = [
        (Signal::INT, Action::CtrlC),
        (Signal::QUIT, Action::CtrlBreak),
        (Signal::TERM, Action::Graceful),
        (Signal::HUP, Action::Graceful),
        (Signal::KILL, Action::Kill),
        (Signal::STOP, Action::Suspend),
        (Signal::TSTP, Action::Suspend),
        (Signal::CONT, Action::Resume),
        (Signal::USR1, Action::Ignore),
        (Signal::USR2, Action::Ignore),
        (Signal::WINCH, Action::Ignore),
    ];
    for (s, a) in cases {
        assert_eq!(map.plan(s), a, "{s}");
    }
}

#[test]
fn term_closes_then_terminates_after_grace_and_reports_the_signal() {
    let dir = TempDir::new();
    let fake = Fake {
        pid: 4_100_001,
        ..Fake::default()
    };
    let map = SignalMap::parse("grace = 150ms").unwrap();
    let started = Instant::now();
    let (exit, acts, status) = run(&dir, fake, map, &[Signal::TERM]);
    assert!(started.elapsed() >= Duration::from_millis(150));
    assert_eq!(acts, vec![Action::Graceful, Action::Kill]);
    assert_eq!(exit, Exit::Signaled(Signal::TERM));
    assert_eq!(status, Some(Exit::Signaled(Signal::TERM)));
    assert_eq!(exit_code(exit), 143);
}

#[test]
fn a_graceful_close_within_grace_keeps_its_own_code() {
    let dir = TempDir::new();
    let fake = Fake {
        pid: 4_100_002,
        closes_with: Some(0),
        ..Fake::default()
    };
    let (exit, acts, _) = run(&dir, fake, SignalMap::default(), &[Signal::HUP]);
    assert_eq!(acts, vec![Action::Graceful]);
    assert_eq!(exit, Exit::Code(0));
}

#[test]
fn kill_and_ctrl_c_are_deaths_by_signal() {
    let dir = TempDir::new();
    let (exit, acts, status) = run(
        &dir,
        Fake {
            pid: 4_100_003,
            ..Fake::default()
        },
        SignalMap::default(),
        &[Signal::KILL],
    );
    assert_eq!(
        (exit, acts, status),
        (
            Exit::Signaled(Signal::KILL),
            vec![Action::Kill],
            Some(Exit::Signaled(Signal::KILL))
        )
    );
    let fake = Fake {
        pid: 4_100_004,
        dies_on_int: true,
        ..Fake::default()
    };
    let (exit, acts, _) = run(&dir, fake, SignalMap::default(), &[Signal::INT]);
    assert_eq!((exit, acts), (Exit::Signaled(Signal::INT), vec![Action::CtrlC]));
}

#[test]
fn stop_cont_and_the_map_then_kill() {
    let dir = TempDir::new();
    let map = SignalMap::parse("USR1 = run reload-it\nUSR2 = stdin x").unwrap();
    let fake = Fake {
        pid: 4_100_005,
        ..Fake::default()
    };
    let sent = [
        Signal::STOP,
        Signal::CONT,
        Signal::USR1,
        Signal::USR2,
        Signal::WINCH,
        Signal::KILL,
    ];
    let (exit, acts, _) = run(&dir, fake, map, &sent);
    assert_eq!(
        acts,
        vec![
            Action::Suspend,
            Action::Resume,
            Action::Run("reload-it".into()),
            Action::Stdin(b"x".to_vec()),
            Action::Ignore,
            Action::Kill
        ]
    );
    assert_eq!(exit, Exit::Signaled(Signal::KILL));
}

#[test]
fn a_native_child_gets_the_real_signal() {
    let dir = TempDir::new();
    let fake = Fake {
        pid: 4_100_006,
        native: true,
        ..Fake::default()
    };
    let (exit, acts, _) = run(
        &dir,
        fake,
        SignalMap::parse("TERM = ignore").unwrap(),
        &[Signal::USR1, Signal::TERM],
    );
    assert_eq!(acts, vec![Action::Native(Signal::USR1), Action::Native(Signal::TERM)]);
    assert_eq!(exit, Exit::Signaled(Signal::TERM));
}

#[test]
fn a_plain_exit_passes_through() {
    let dir = TempDir::new();
    let fake = Fake {
        pid: 4_100_007,
        ..Fake::default()
    };
    *fake.ended.lock().unwrap() = Some(Exit::Code(3));
    let (exit, acts, _) = run(&dir, fake, SignalMap::default(), &[]);
    assert_eq!((exit, acts), (Exit::Code(3), vec![]));
    assert_eq!(exit_code(exit), 3);
}
