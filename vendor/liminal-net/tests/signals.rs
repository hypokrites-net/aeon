//! The signal service (docs/SIGNALS.md), over the network backend, in this process only.

mod common;

use common::{TempDir, quick};
use liminal_net::signals::{Backend, Signals};
use liminal_net::{Outcome, SendOptions, Signal, SignalTarget};
use std::time::Duration;

fn client(dir: &TempDir) -> Signals {
    let ipc_dir = dir.path().join("ipc");
    let key = liminal_net::key::load_or_create(&ipc_dir).unwrap();
    Signals::with(ipc_dir, key, dir.path().join("scope"), quick(), Backend::Network).unwrap()
}

// pids no real registration uses: the scope is the test's own anyway
const A: u32 = 4_000_001;
const B: u32 = 4_000_002;
const C: u32 = 4_000_003;

#[test]
fn names_and_numbers() {
    assert_eq!(Signal::from_name("SIGTERM"), Some(Signal::TERM));
    assert_eq!(Signal::from_name("term"), Some(Signal::TERM));
    assert_eq!(Signal::from_name("9"), Some(Signal::KILL));
    assert_eq!(Signal::from_name("IOT").map(|s| s.number()), Some(6));
    assert_eq!(Signal::from_name("RTMIN+2").map(|s| s.number()), Some(36));
    assert_eq!(Signal::from_name("RTMAX-1").map(|s| s.number()), Some(63));
    assert_eq!(Signal::from_name("RTMAX+1"), None);
    assert_eq!(Signal::from_name("NOPE"), None);
    assert_eq!(Signal::from_number(32), None);
    assert_eq!(Signal::all().count(), 31 + 31);
    for s in Signal::all() {
        assert_eq!(Signal::from_name(&s.name()), Some(s), "{s}");
    }
    assert_eq!(Signal::TERM.to_string(), "SIGTERM");
}

#[test]
fn one_process_gets_its_signals_in_order() {
    let dir = TempDir::new();
    let signals = client(&dir);
    let handle = signals.register(A, A).unwrap();
    assert!(!handle.is_native());
    let sent = [
        Signal::INT,
        Signal::USR1,
        Signal::TERM,
        Signal::from_name("RTMIN+3").unwrap(),
    ];
    for s in sent {
        assert_eq!(signals.send(&SignalTarget::Pid(A), s), Outcome::Delivered(1));
    }
    let got: Vec<Signal> = (0..4)
        .map(|_| handle.recv_timeout(Duration::from_secs(5)).unwrap().signal)
        .collect();
    assert_eq!(got, sent);
    assert!(handle.try_recv().is_none());
}

#[test]
fn the_fire_names_sender_and_target() {
    let dir = TempDir::new();
    let signals = client(&dir);
    let handle = signals.register(A, B).unwrap();
    assert_eq!(
        signals.send(&SignalTarget::Group(B), Signal::HUP),
        Outcome::Delivered(1)
    );
    let fire = handle.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(fire.signal, Signal::HUP);
    assert_eq!(fire.sender, std::process::id());
    assert!(fire.sender_node.starts_with("sig-send-"));
    assert_eq!(fire.target, SignalTarget::Group(B));
}

#[test]
fn signal_zero_checks_and_queues_nothing() {
    let dir = TempDir::new();
    let signals = client(&dir);
    let handle = signals.register(A, A).unwrap();
    let zero = Signal::from_number(0).unwrap();
    assert_eq!(signals.send(&SignalTarget::Pid(A), zero), Outcome::Delivered(1));
    assert_eq!(signals.send(&SignalTarget::Pid(B), zero), Outcome::NoSuchTarget);
    assert!(handle.recv_timeout(Duration::from_millis(100)).is_none());
}

#[test]
fn a_group_reaches_every_member_and_no_one_else() {
    let dir = TempDir::new();
    let signals = client(&dir);
    let a = signals.register(A, 77).unwrap();
    let b = signals.register(B, 77).unwrap();
    let c = signals.register(C, C).unwrap();
    assert_eq!(
        signals.send(&SignalTarget::Group(77), Signal::TSTP),
        Outcome::Delivered(2)
    );
    for h in [&a, &b] {
        assert_eq!(h.recv_timeout(Duration::from_secs(5)).unwrap().signal, Signal::TSTP);
    }
    assert!(c.recv_timeout(Duration::from_millis(100)).is_none());
    drop(b);
    assert_eq!(
        signals.send(&SignalTarget::Group(77), Signal::CONT),
        Outcome::Delivered(1)
    );
    drop(a);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        signals.send(&SignalTarget::Group(77), Signal::CONT),
        Outcome::NoSuchTarget
    );
}

#[test]
fn no_such_process() {
    let dir = TempDir::new();
    let signals = client(&dir);
    assert_eq!(signals.send(&SignalTarget::Pid(A), Signal::TERM), Outcome::NoSuchTarget);
    assert_eq!(
        signals.send(&SignalTarget::Group(A), Signal::TERM),
        Outcome::NoSuchTarget
    );
    assert_eq!(
        signals.send(&SignalTarget::Object("x".into()), Signal::TERM),
        Outcome::NoSuchTarget
    );
}

#[test]
fn unregistered_is_gone() {
    let dir = TempDir::new();
    let signals = client(&dir);
    let handle = signals.register(A, A).unwrap();
    drop(handle);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(signals.send(&SignalTarget::Pid(A), Signal::TERM), Outcome::NoSuchTarget);
}

#[test]
fn a_second_registration_is_refused() {
    let dir = TempDir::new();
    let signals = client(&dir);
    let _first = signals.register(A, A).unwrap();
    assert!(signals.register(A, A).is_err());
}

#[test]
fn another_key_is_refused() {
    let dir = TempDir::new();
    let signals = client(&dir);
    let _handle = signals.register(A, A).unwrap();
    let ipc_dir = dir.path().join("ipc");
    let other = Signals::with(
        ipc_dir,
        liminal_net::Key::from_bytes(vec![b'0'; 64]),
        dir.path().join("scope"),
        quick(),
        Backend::Network,
    )
    .unwrap();
    assert!(matches!(
        other.send(&SignalTarget::Pid(A), Signal::TERM),
        Outcome::Refused(_)
    ));
}

#[test]
fn objects_and_a_waker() {
    let dir = TempDir::new();
    let signals = client(&dir);
    let obj = signals.register_object("jobs").unwrap();
    assert_eq!(obj.node_name(), Some("sig-obj-jobs"));
    let waker = obj.waker();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        waker.wake();
    });
    assert!(obj.recv().is_none(), "the waker ends a blocking wait");
    t.join().unwrap();
    let receiving = std::thread::spawn(move || obj.recv().map(|f| f.signal));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(
        signals.send(&SignalTarget::Object("jobs".into()), Signal::WINCH),
        Outcome::Delivered(1)
    );
    assert_eq!(receiving.join().unwrap(), Some(Signal::WINCH));
}

#[test]
fn many_senders_each_in_order() {
    let dir = TempDir::new();
    let signals = std::sync::Arc::new(client(&dir));
    let handle = signals.register(A, A).unwrap();
    let senders: Vec<_> = (0..3)
        .map(|_| {
            let ipc_dir = dir.path().join("ipc");
            let key = liminal_net::key::load_or_create(&ipc_dir).unwrap();
            let s = Signals::with(ipc_dir, key, dir.path().join("scope"), quick(), Backend::Network).unwrap();
            std::thread::spawn(move || {
                for n in 34..=44 {
                    assert_eq!(
                        s.send(&SignalTarget::Pid(A), Signal::from_number(n).unwrap()),
                        Outcome::Delivered(1)
                    );
                }
            })
        })
        .collect();
    for t in senders {
        t.join().unwrap();
    }
    let mut by_sender: std::collections::HashMap<String, Vec<i32>> = Default::default();
    while let Some(f) = handle.recv_timeout(Duration::from_millis(500)) {
        by_sender.entry(f.sender_node).or_default().push(f.signal.number());
    }
    assert_eq!(by_sender.len(), 3);
    for v in by_sender.values() {
        assert_eq!(v, &(34..=44).collect::<Vec<_>>());
    }
}

#[test]
fn a_wrapper_registers_another_pid_and_reports_its_end() {
    let dir = TempDir::new();
    let signals = client(&dir);
    let handle = signals.register(C, C).unwrap();
    assert_eq!(signals.status(&SignalTarget::Pid(C)), Ok(None));
    assert_eq!(signals.send(&SignalTarget::Pid(C), Signal::TERM), Outcome::Delivered(1));
    handle.report_exit(liminal_net::Exit::Signaled(Signal::TERM));
    assert_eq!(
        signals.status(&SignalTarget::Pid(C)),
        Ok(Some(liminal_net::Exit::Signaled(Signal::TERM)))
    );
    assert!(matches!(
        signals.send(&SignalTarget::Pid(C), Signal::TERM),
        Outcome::Refused(_)
    ));
    assert_eq!(signals.status(&SignalTarget::Pid(A)), Err(Outcome::NoSuchTarget));
}

#[test]
fn a_repeated_request_id_is_queued_once() {
    let dir = TempDir::new();
    let signals = client(&dir);
    let handle = signals.register(A, A).unwrap();
    let id = SendOptions::new_id();
    let once = SendOptions {
        id: Some(id.clone()),
        value: None,
    };
    for _ in 0..3 {
        assert_eq!(
            signals.send_with(&SignalTarget::Pid(A), Signal::USR1, &once),
            Outcome::Delivered(1)
        );
    }
    let other = SendOptions {
        id: Some(SendOptions::new_id()),
        value: None,
    };
    assert_eq!(
        signals.send_with(&SignalTarget::Pid(A), Signal::USR2, &other),
        Outcome::Delivered(1)
    );
    let first = handle.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!((first.signal, first.id.as_deref()), (Signal::USR1, Some(id.as_str())));
    assert_eq!(
        handle.recv_timeout(Duration::from_secs(5)).unwrap().signal,
        Signal::USR2
    );
    assert!(handle.recv_timeout(Duration::from_millis(100)).is_none());
    // without an id nothing is dropped, as before
    for _ in 0..2 {
        assert_eq!(signals.send(&SignalTarget::Pid(A), Signal::HUP), Outcome::Delivered(1));
    }
    for _ in 0..2 {
        let fire = handle.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!((fire.signal, fire.id, fire.value), (Signal::HUP, None, None));
    }
}

#[test]
fn a_refusal_reaches_the_sender() {
    let dir = TempDir::new();
    let signals = client(&dir);
    let handle = signals.register_object("guarded").unwrap();
    let me = std::process::id();
    handle.admit_with(move |fire| {
        assert_eq!(fire.sender, me);
        if fire.signal == Signal::KILL {
            Err(format!("no {} from {}", fire.signal, fire.sender_node))
        } else {
            Ok(())
        }
    });
    let to = SignalTarget::Object("guarded".into());
    match signals.send(&to, Signal::KILL) {
        Outcome::Refused(why) => assert!(why.contains("no SIGKILL from sig-send-"), "{why}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(signals.send(&to, Signal::TERM), Outcome::Delivered(1));
    assert_eq!(
        handle.recv_timeout(Duration::from_secs(5)).unwrap().signal,
        Signal::TERM
    );
    assert!(handle.try_recv().is_none());
}

#[test]
fn a_value_travels_with_the_signal() {
    let dir = TempDir::new();
    let signals = client(&dir);
    let handle = signals.register(A, A).unwrap();
    let with = SendOptions {
        id: None,
        value: Some(-42_000_000_000),
    };
    assert_eq!(
        signals.send_with(&SignalTarget::Pid(A), Signal::from_name("RTMIN").unwrap(), &with),
        Outcome::Delivered(1)
    );
    let fire = handle.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(fire.value, Some(-42_000_000_000));
    assert_eq!(fire.to_value()["value"], -42_000_000_000i64);
}

/// The node drains before it ends (NETWORK.md §4.3): a check running when its handle is dropped is waited for, and its
/// verdict still reaches the sender; signals that come meanwhile find the target gone, and never wait for the check.
#[test]
fn a_check_running_at_unregistration_still_answers_its_sender() {
    for verdict in [Err("no".to_string()), Ok(())] {
        let dir = TempDir::new();
        let signals = std::sync::Arc::new(client(&dir));
        let handle = signals.register(A, A).unwrap();
        // the synapse is open before the check blocks, as a client that signals often holds it
        assert_eq!(signals.send(&SignalTarget::Pid(A), Signal::HUP), Outcome::Delivered(1));
        let (entered, checking) = std::sync::mpsc::channel();
        let (decide, decision) = std::sync::mpsc::channel::<Result<(), String>>();
        let decision = std::sync::Mutex::new(decision);
        handle.admit_with(move |_| {
            entered.send(()).unwrap();
            decision
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(4))
                .expect("a verdict")
        });
        let sending = std::thread::spawn({
            let signals = signals.clone();
            move || signals.send(&SignalTarget::Pid(A), Signal::TERM)
        });
        checking.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(handle);
        assert_eq!(signals.send(&SignalTarget::Pid(A), Signal::INT), Outcome::NoSuchTarget);
        assert_eq!(signals.status(&SignalTarget::Pid(A)), Err(Outcome::NoSuchTarget));
        assert!(!sending.is_finished());
        let expected = match &verdict {
            Err(why) => Outcome::Refused(why.clone()),
            // the check passed, but nobody is left to take the signal
            Ok(()) => Outcome::NoSuchTarget,
        };
        decide.send(verdict).unwrap();
        assert_eq!(sending.join().unwrap(), expected);
    }
}

/// The drain gives connections five seconds. Past them the sender is let go, and the signal is not called delivered.
#[test]
fn a_check_that_outlives_the_drain_delivers_nothing() {
    let dir = TempDir::new();
    let signals = std::sync::Arc::new(client(&dir));
    let handle = signals.register(A, A).unwrap();
    let (entered, checking) = std::sync::mpsc::channel();
    let (decide, decision) = std::sync::mpsc::channel::<()>();
    let decision = std::sync::Mutex::new(decision);
    handle.admit_with(move |_| {
        entered.send(()).unwrap();
        let _ = decision.lock().unwrap().recv_timeout(Duration::from_secs(20));
        Ok(())
    });
    let sending = std::thread::spawn({
        let signals = signals.clone();
        move || signals.send(&SignalTarget::Pid(A), Signal::TERM)
    });
    checking.recv_timeout(Duration::from_secs(5)).unwrap();
    drop(handle);
    assert_eq!(sending.join().unwrap(), Outcome::NoSuchTarget);
    assert!(signals.register(A, A).is_err(), "the check still holds the name");
    decide.send(()).unwrap();
}

/// Whatever the ending node is doing when the signal comes: refusing, saying it leaves, or gone.
#[test]
fn a_signal_sent_after_unregistration_is_never_called_delivered() {
    let dir = TempDir::new();
    let signals = client(&dir);
    let to = SignalTarget::Object("brief".into());
    for _ in 0..50 {
        // the address is free again once the node before has ended
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let handle = loop {
            match signals.register_object("brief") {
                Ok(handle) => break handle,
                Err(e) => assert!(std::time::Instant::now() < deadline, "{e}"),
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(signals.send(&to, Signal::USR1), Outcome::Delivered(1));
        drop(handle);
        assert_eq!(signals.send(&to, Signal::USR1), Outcome::NoSuchTarget);
    }
}
