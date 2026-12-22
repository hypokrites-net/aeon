// SPDX-License-Identifier: BSD-3-Clause
//! POSIX signals through liminal-net (T1455).
//!
//! liminal-net is the signal client zeta uses: on Linux a pass-through to
//! `kill(2)`/`killpg(3)` (Aeon keeps its own `sigaction` handlers), on
//! Windows the node network, where Aeon registers as `sig-pid-<pid>` and a
//! thread takes each delivered signal. Both paths decide what a signal does
//! with two tables: `view_action` here for the live view, and
//! `run::control::control` for `aeon run` (T1483), which also registers
//! the object `aeon-run-<control>` and never forwards a signal as it came.
//!
//! When liminal-net cannot start, the console and signal handlers Aeon had
//! before keep working, and it says so once.
use liminal_net::signals::{Backend, Handle, Waker};
pub use liminal_net::{Fire, Outcome, Signal, SignalTarget, Signals};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

/// Every POSIX signal the brief names, by name (liminal-net's table gives the
/// Linux number, the number on the wire on every OS).
pub const POSIX: [&str; 29] = [
    "HUP", "INT", "QUIT", "ILL", "TRAP", "ABRT", "BUS", "FPE", "KILL", "USR1", "SEGV", "USR2",
    "PIPE", "ALRM", "TERM", "CHLD", "CONT", "STOP", "TSTP", "TTIN", "TTOU", "URG", "XCPU", "XFSZ",
    "VTALRM", "PROF", "POLL", "SYS", "WINCH",
];

/// A signal by name; `None` for a name liminal-net does not know.
pub fn by_name(name: &str) -> Option<Signal> {
    Signal::from_name(name)
}

/// What POSIX does with a signal nobody handles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Default {
    Terminate,
    Core,
    Stop,
    Continue,
    Ignore,
}

/// The default action (POSIX signal.h; WINCH as every Unix has it).
pub fn default_action(signal: Signal) -> Default {
    match signal.number() {
        3 | 4 | 5 | 6 | 7 | 8 | 11 | 24 | 25 | 31 => Default::Core,
        17 | 23 | 28 => Default::Ignore,
        18 => Default::Continue,
        19..=22 => Default::Stop,
        _ => Default::Terminate,
    }
}

/// KILL and STOP can be neither caught nor ignored.
pub fn catchable(signal: Signal) -> bool {
    !matches!(signal.number(), 9 | 19)
}

/// What the live view does with a signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewAction {
    /// Leave the view through its guards and exit with this status (128+n).
    Exit(i32),
    /// Redraw the whole screen.
    Redraw,
    /// Restore the terminal, then stop.
    Suspend,
    /// Continue after a stop and redraw.
    Resume,
    /// Nothing.
    Ignore,
}

/// HUP, INT and TERM end the view with 128+n; WINCH redraws; TSTP restores
/// the terminal before stopping and CONT redraws. Every other signal takes its
/// default action, the terminal still put back first: terminate (with core or
/// not) exits with 128+n, stop suspends, ignore does nothing.
pub fn view_action(signal: Signal) -> ViewAction {
    let n = signal.number();
    match n {
        28 => ViewAction::Redraw,
        18 => ViewAction::Resume,
        20 => ViewAction::Suspend,
        _ => match default_action(signal) {
            Default::Terminate | Default::Core => ViewAction::Exit(128 + n),
            Default::Stop => ViewAction::Suspend,
            Default::Continue => ViewAction::Resume,
            Default::Ignore => ViewAction::Ignore,
        },
    }
}

/// The once-only notice that liminal-net is not in use.
static NOTICED: AtomicBool = AtomicBool::new(false);

/// Says once, on stderr, that the old handlers are in use.
pub fn fallback_notice(why: &dyn std::fmt::Display) -> bool {
    if NOTICED.swap(true, Ordering::SeqCst) {
        return false;
    }
    eprintln!("aeon: liminal-net unavailable ({why}); using the built-in signal handlers");
    true
}

/// The user's signal client, or the reason there is none.
pub fn client() -> io::Result<Signals> {
    Signals::from_env()
}

/// Aeon's registration as a liminal-net process. Under the POSIX backend
/// nothing is served (signals arrive by `sigaction`) and no thread starts.
pub struct Listener {
    stop: Arc<AtomicBool>,
    waker: Option<Waker>,
    thread: Option<JoinHandle<()>>,
}

impl Listener {
    /// Registers `pid` (its own group) and hands each delivered signal to
    /// `act` on a thread of its own.
    pub fn start(
        signals: Signals,
        pid: u32,
        act: impl Fn(Fire) + Send + 'static,
    ) -> io::Result<Listener> {
        let handle = signals.register(pid, pid)?;
        Self::serving(signals, handle, act)
    }

    /// Registers the object `name` (over the network on every OS) and hands
    /// each delivered signal, with its sender, to `act`. `admit` checks each
    /// signal first; its refusal reaches the sender as `Outcome::Refused`.
    pub fn object(
        signals: Signals,
        name: &str,
        admit: impl Fn(&Fire) -> Result<(), String> + Send + Sync + 'static,
        act: impl Fn(Fire) + Send + 'static,
    ) -> io::Result<Listener> {
        let handle = signals.register_object(name)?;
        handle.admit_with(admit);
        Self::serving(signals, handle, act)
    }

    fn serving(
        signals: Signals,
        handle: Handle,
        act: impl Fn(Fire) + Send + 'static,
    ) -> io::Result<Listener> {
        let stop = Arc::new(AtomicBool::new(false));
        if handle.is_native() {
            return Ok(Listener {
                stop,
                waker: None,
                thread: None,
            });
        }
        let waker = handle.waker();
        let flag = stop.clone();
        let thread = std::thread::Builder::new()
            .name("aeon-signals".into())
            .spawn(move || serve(signals, handle, &flag, act))?;
        Ok(Listener {
            stop,
            waker: Some(waker),
            thread: Some(thread),
        })
    }

    /// Whether signals come through the node network (Windows).
    pub fn is_network(&self) -> bool {
        self.thread.is_some()
    }
}

fn serve(_signals: Signals, handle: Handle, stop: &AtomicBool, act: impl Fn(Fire)) {
    while !stop.load(Ordering::SeqCst) {
        if let Some(fire) = handle.recv_timeout(Duration::from_millis(250)) {
            act(fire);
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(waker) = &self.waker {
            waker.wake();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The native backend's name, for messages.
pub fn backend_name(signals: &Signals) -> &'static str {
    match signals.backend() {
        Backend::Posix => "POSIX",
        Backend::Network => "node network",
    }
}

#[cfg(test)]
pub(crate) mod testing {
    //! liminal-net's test transport: the network backend over a scratch key
    //! folder, served in this process. Nothing starts a process or leaves
    //! the machine.
    use super::*;
    use liminal_net::Timing;
    use std::path::PathBuf;

    pub(crate) struct Scratch(PathBuf);

    impl Scratch {
        pub(crate) fn new() -> Scratch {
            let dir = std::env::temp_dir().join(format!(
                "aeon-sig-{}-{}",
                std::process::id(),
                &liminal_net::handshake::nonce()[..12]
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        pub(crate) fn client(&self) -> Signals {
            let ipc = self.0.join("ipc");
            let key = liminal_net::key::load_or_create(&ipc).unwrap();
            let timing = Timing {
                start_wait: Duration::from_secs(5),
                grace: Duration::from_millis(200),
                hello_wait: Duration::from_secs(1),
                quiet: Duration::from_secs(60),
                reach_wait: Duration::from_secs(5),
                coalesce: Duration::from_millis(100),
            };
            Signals::with(ipc, key, self.0.join("scope"), timing, Backend::Network).unwrap()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::Scratch;
    use super::*;
    use crate::run::control::{Control, control, object_name};
    use std::sync::mpsc;

    // Pids no real registration uses; each test has its own scope anyway.
    const VIEW: u32 = 4_100_001;

    /// What one signal must do, as POSIX and the zsh fork's C03traps expect.
    struct Expect {
        default: Default,
        view: ViewAction,
        run: Control,
    }

    /// Delivers `name` through liminal-net to a registered live view and to
    /// a run's object `aeon-run-<control>`, and checks what each does with it
    /// and that the run sees the sender.
    fn check(name: &str, expect: Expect) {
        let signal = by_name(name).unwrap_or_else(|| panic!("{name} unknown"));
        assert_eq!(default_action(signal), expect.default, "{name} default");
        assert_eq!(catchable(signal), !matches!(name, "KILL" | "STOP"));
        assert_eq!(view_action(signal), expect.view, "{name} in the view");
        assert_eq!(control(signal), expect.run, "{name} in run");

        let scratch = Scratch::new();
        // The live view: what reaches it, and what it does.
        let (tx, rx) = mpsc::channel();
        let view = Listener::start(scratch.client(), VIEW, move |f| {
            let _ = tx.send((f.signal, view_action(f.signal)));
        })
        .unwrap();
        assert!(view.is_network());
        let sender = scratch.client();
        assert_eq!(
            sender.send(&SignalTarget::Pid(VIEW), signal),
            Outcome::Delivered(1)
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(10)).unwrap(),
            (signal, expect.view),
            "{name} through liminal-net"
        );
        drop(view);

        // aeon run: its object receives the signal with its sender.
        let (tx, rx) = mpsc::channel();
        let name_ = object_name(42);
        let _run = Listener::object(
            scratch.client(),
            &name_,
            |_| Ok(()),
            move |f| {
                let _ = tx.send(f);
            },
        )
        .unwrap();
        assert_eq!(
            sender.send(&SignalTarget::Object(name_), signal),
            Outcome::Delivered(1)
        );
        let fire = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(fire.signal, signal);
        assert_eq!(fire.sender, std::process::id(), "{name} sender pid");
        assert!(!fire.sender_node.is_empty(), "{name} sender node");
        assert_eq!(control(fire.signal), expect.run);
    }

    macro_rules! posix {
        ($($test:ident: $name:literal => $default:ident, $view:expr, $run:ident;)*) => {
            $(
                #[test]
                fn $test() {
                    check($name, Expect { default: Default::$default, view: $view, run: Control::$run });
                }
            )*

            #[test]
            fn every_posix_signal_has_its_test() {
                let tested = [$($name),*];
                assert_eq!(tested, POSIX);
            }
        };
    }

    use ViewAction::{Exit, Ignore, Redraw, Resume, Suspend};

    posix! {
        sighup: "HUP" => Terminate, Exit(129), Stop;
        sigint: "INT" => Terminate, Exit(130), Stop;
        sigquit: "QUIT" => Core, Exit(131), Quit;
        sigill: "ILL" => Core, Exit(132), Ignore;
        sigtrap: "TRAP" => Core, Exit(133), Ignore;
        sigabrt: "ABRT" => Core, Exit(134), Ignore;
        sigbus: "BUS" => Core, Exit(135), Ignore;
        sigfpe: "FPE" => Core, Exit(136), Ignore;
        sigkill: "KILL" => Terminate, Exit(137), Kill;
        sigusr1: "USR1" => Terminate, Exit(138), Checkpoint;
        sigsegv: "SEGV" => Core, Exit(139), Ignore;
        sigusr2: "USR2" => Terminate, Exit(140), Reload;
        sigpipe: "PIPE" => Terminate, Exit(141), Ignore;
        sigalrm: "ALRM" => Terminate, Exit(142), Ignore;
        sigterm: "TERM" => Terminate, Exit(143), Stop;
        sigchld: "CHLD" => Ignore, Ignore, Ignore;
        sigcont: "CONT" => Continue, Resume, Resume;
        sigstop: "STOP" => Stop, Suspend, Pause;
        sigtstp: "TSTP" => Stop, Suspend, Pause;
        sigttin: "TTIN" => Stop, Suspend, Ignore;
        sigttou: "TTOU" => Stop, Suspend, Ignore;
        sigurg: "URG" => Ignore, Ignore, Ignore;
        sigxcpu: "XCPU" => Core, Exit(152), Ignore;
        sigxfsz: "XFSZ" => Core, Exit(153), Ignore;
        sigvtalrm: "VTALRM" => Terminate, Exit(154), Ignore;
        sigprof: "PROF" => Terminate, Exit(155), Ignore;
        sigpoll: "POLL" => Terminate, Exit(157), Ignore;
        sigsys: "SYS" => Core, Exit(159), Ignore;
        sigwinch: "WINCH" => Ignore, Redraw, Ignore;
    }

    /// Study test 2: 100 mixed signals to the run object arrive in the order
    /// sent, none merged, each with the sender's pid and node.
    #[test]
    fn the_run_object_keeps_order_and_sender() {
        let scratch = Scratch::new();
        let (tx, rx) = mpsc::channel();
        let name = object_name(7);
        let _run = Listener::object(
            scratch.client(),
            &name,
            |_| Ok(()),
            move |f| {
                let _ = tx.send(f);
            },
        )
        .unwrap();
        let sender = scratch.client();
        let mix = ["USR1", "TSTP", "CONT", "USR1", "USR2", "TSTP", "CONT"];
        let sent: Vec<Signal> = (0..100)
            .map(|i| by_name(mix[i % mix.len()]).unwrap())
            .collect();
        for s in &sent {
            let to = SignalTarget::Object(name.clone());
            assert_eq!(sender.send(&to, *s), Outcome::Delivered(1));
        }
        let got: Vec<Fire> = (0..100)
            .map(|_| rx.recv_timeout(Duration::from_secs(10)).unwrap())
            .collect();
        assert_eq!(got.iter().map(|f| f.signal).collect::<Vec<_>>(), sent);
        assert!(got.iter().all(|f| f.sender == std::process::id()));
        assert!(got.iter().all(|f| f.sender_node == got[0].sender_node));
        assert!(!got[0].sender_node.is_empty());
    }

    /// Study test 9: a restarted wrapper has a new object; the old name is
    /// gone.
    #[test]
    fn an_old_run_object_is_no_target() {
        let scratch = Scratch::new();
        let _new = Listener::object(scratch.client(), &object_name(2), |_| Ok(()), |_| {}).unwrap();
        let sender = scratch.client();
        let old = SignalTarget::Object(object_name(1));
        assert_eq!(sender.send(&old, Signal::USR1), Outcome::NoSuchTarget);
    }

    /// Study test 8 over the network: the object's admit check refuses a
    /// sender inside the run's tree and an unaccepted signal, and the
    /// refusal reaches the sender; nothing refused is queued.
    #[test]
    fn the_run_object_refusal_reaches_the_sender() {
        let scratch = Scratch::new();
        let (tx, rx) = mpsc::channel();
        let name = object_name(11);
        let me = std::process::id();
        let _run = Listener::object(
            scratch.client(),
            &name,
            move |f| crate::run::control::admit(f.signal, f.sender, |p| p == me),
            move |f| {
                let _ = tx.send(f);
            },
        )
        .unwrap();
        let sender = scratch.client();
        let to = SignalTarget::Object(name);
        match sender.send(&to, Signal::TERM) {
            Outcome::Refused(why) => assert!(why.contains("inside the run's tree"), "{why}"),
            other => panic!("not refused: {other:?}"),
        }
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
    }

    #[test]
    fn the_fallback_is_announced_once() {
        let first = fallback_notice(&"test");
        assert!(!fallback_notice(&"test"));
        // Another test may have announced it first; either way only once.
        let _ = first;
        assert!(NOTICED.load(Ordering::SeqCst));
    }
}
