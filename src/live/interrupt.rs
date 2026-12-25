// SPDX-License-Identifier: BSD-3-Clause
//! Signals and console events that would end the live view without unwinding.
//! The handler only records the first one; the view loop sees it within one
//! poll, returns through its guards (cursor, alternate screen, raw mode, input
//! mode) and `run` then exits with the conventional status.
//!
//! Signals also come through liminal-net (`crate::signals`): on Windows over
//! the node network, from any program, and on Linux by the handlers below
//! (liminal-net's POSIX pass-through). Both go through `apply`.
#![allow(unsafe_code)]
use crate::signals::{self, ViewAction};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

static PENDING: AtomicI32 = AtomicI32::new(0);
static RESTORED: AtomicBool = AtomicBool::new(false);
/// This process has no terminal to put back, and writes until it ends.
static WRITES: AtomicBool = AtomicBool::new(false);
/// How long Windows waits at most for the answer that ends this process.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) const ANSWER: std::time::Duration = std::time::Duration::from_secs(4);
static REDRAW: AtomicBool = AtomicBool::new(false);
static SUSPEND: AtomicBool = AtomicBool::new(false);
static RESUMED: AtomicBool = AtomicBool::new(false);

/// What a signal does to the view (`signals::view_action`). Safe in a signal
/// handler: atomics only.
pub(crate) fn apply(action: ViewAction) {
    match action {
        ViewAction::Exit(code) => note(code),
        ViewAction::Redraw => REDRAW.store(true, Ordering::SeqCst),
        ViewAction::Suspend => SUSPEND.store(true, Ordering::SeqCst),
        ViewAction::Resume => {
            RESUMED.store(true, Ordering::SeqCst);
            REDRAW.store(true, Ordering::SeqCst);
        }
        ViewAction::Ignore => {}
    }
}

/// What a signal asks of the view.
pub(super) enum Signal {
    End,
    /// Give the terminal back and stop.
    Stop,
    /// Every line again.
    Redraw,
}

/// The next one that waits.
pub(super) fn next() -> Option<Signal> {
    if pending() {
        return Some(Signal::End);
    }
    if take_suspend() {
        return Some(Signal::Stop);
    }
    take_redraw().then_some(Signal::Redraw)
}

/// A redraw was asked for (WINCH, CONT), once.
pub(super) fn take_redraw() -> bool {
    REDRAW.swap(false, Ordering::SeqCst)
}

/// A stop was asked for (TSTP and the other stop signals), once.
pub(super) fn take_suspend() -> bool {
    SUSPEND.swap(false, Ordering::SeqCst)
}

/// Stops this process once the terminal is restored: on Unix by SIGSTOP; on
/// Windows, which cannot stop a process, by waiting for CONT or an ending
/// signal.
pub(super) fn stop_self() {
    RESUMED.store(false, Ordering::SeqCst);
    os::stop();
    while !RESUMED.load(Ordering::SeqCst) && !pending() {
        if os::STOPS_ITSELF {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Record an exit status; the first one wins.
fn note(code: i32) {
    let _ = PENDING.compare_exchange(0, code, Ordering::SeqCst, Ordering::SeqCst);
}

/// A service manager that sends no signal says that this ends.
#[cfg(windows)]
pub(super) fn end() {
    const TERM: i32 = 143;
    note(TERM);
}

pub(super) fn pending() -> bool {
    PENDING.load(Ordering::SeqCst) != 0
}

/// A Ctrl+C that was typed to another program while it had the terminal
/// (sudo's question for admin mode) reached this one too: it is no end.
pub(super) fn forgive() {
    const INT: i32 = 130;
    let _ = PENDING.compare_exchange(INT, 0, Ordering::SeqCst, Ordering::SeqCst);
}

/// Windows ends a process once its handler returns. That of a resident waits
/// for the end that the process gives itself, not for the view alone.
pub(super) fn to_the_end() {
    WRITES.store(true, Ordering::SeqCst);
}

/// The recorded exit status, once.
pub(super) fn take() -> Option<i32> {
    match PENDING.swap(0, Ordering::SeqCst) {
        0 => None,
        code => Some(code),
    }
}

#[cfg(unix)]
mod os {
    use super::*;
    /// The signals the view handles itself (liminal-net's POSIX path keeps
    /// the process's own handlers); every other one keeps its OS default.
    /// Linux numbers, which are the numbers on x86-64 and arm64 Linux.
    pub(super) const SIGNALS: [i32; 6] = [SIGHUP, SIGINT, SIGTERM, SIGWINCH, SIGTSTP, SIGCONT];
    const SIGHUP: i32 = 1;
    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;
    const SIGCONT: i32 = 18;
    const SIGSTOP: i32 = 19;
    const SIGTSTP: i32 = 20;
    const SIGWINCH: i32 = 28;
    const SIG_ERR: usize = usize::MAX;
    pub(super) const STOPS_ITSELF: bool = true;

    unsafe extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
        fn raise(sig: i32) -> i32;
    }

    pub(super) extern "C" fn on_signal(sig: i32) {
        if let Some(s) = signals::Signal::from_number(sig) {
            apply(signals::view_action(s));
        }
    }

    pub(super) fn stop() {
        unsafe { raise(SIGSTOP) };
    }

    pub(super) struct Handlers(Vec<(i32, usize)>);

    impl Handlers {
        pub(super) fn install() -> io::Result<Self> {
            let handler = on_signal as extern "C" fn(i32) as usize;
            let mut previous = Handlers(Vec::new());
            for sig in SIGNALS {
                let old = unsafe { signal(sig, handler) };
                if old == SIG_ERR {
                    return Err(io::Error::last_os_error());
                }
                previous.0.push((sig, old));
            }
            Ok(previous)
        }
    }

    impl Drop for Handlers {
        fn drop(&mut self) {
            for &(sig, old) in self.0.iter().rev() {
                unsafe { signal(sig, old) };
            }
        }
    }

    #[cfg(test)]
    pub(super) fn current(sig: i32) -> usize {
        // Read by swapping in the default and back.
        let old = unsafe { signal(sig, 0) };
        unsafe { signal(sig, old) };
        old
    }
}

#[cfg(windows)]
mod os {
    use super::*;
    const CTRL_C: u32 = 0;
    const CTRL_BREAK: u32 = 1;
    const CTRL_CLOSE: u32 = 2;
    pub(super) const STOPS_ITSELF: bool = false;

    pub(super) fn stop() {}

    unsafe extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }

    /// Exit status for a console event, in the Unix convention.
    pub(super) fn code(event: u32) -> i32 {
        match event {
            CTRL_C => 128 + 2,
            CTRL_BREAK => 128 + 21,
            _ => 128 + 1,
        }
    }

    /// Whether an event ends this process. Windows tells every service when
    /// anybody signs out; what ends a service comes from its manager.
    pub(super) fn counts(event: u32, service: bool) -> bool {
        !service || event <= CTRL_CLOSE
    }

    pub(super) unsafe extern "system" fn on_ctrl(event: u32) -> i32 {
        if !counts(event, crate::service::scm::manages()) {
            return 1;
        }
        note(code(event));
        if event >= CTRL_CLOSE {
            // Windows ends the process once this returns: wait (within its
            // five-second allowance) for the view to put the console back.
            let until = std::time::Instant::now() + ANSWER;
            while !RESTORED.load(Ordering::SeqCst) && std::time::Instant::now() < until {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        1
    }

    pub(super) struct Handlers;

    impl Handlers {
        pub(super) fn install() -> io::Result<Self> {
            if unsafe { SetConsoleCtrlHandler(Some(on_ctrl), 1) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Handlers)
        }
    }

    impl Drop for Handlers {
        fn drop(&mut self) {
            unsafe { SetConsoleCtrlHandler(Some(on_ctrl), 0) };
        }
    }
}

/// Handlers held for the life of the view. Declare it before the terminal
/// guards so it drops after them: dropping it marks the console restored
/// and puts the previous handlers back.
pub(super) struct Armed {
    _handlers: os::Handlers,
    _net: Option<signals::Listener>,
}

impl Armed {
    /// The OS handlers, and Aeon's liminal-net registration. Without
    /// liminal-net the OS handlers alone remain, said once.
    pub(super) fn arm() -> io::Result<Self> {
        let net = signals::client().and_then(|client| {
            signals::Listener::start(client, std::process::id(), |f: signals::Fire| {
                apply(signals::view_action(f.signal))
            })
        });
        let net = match net {
            Ok(listener) => Some(listener),
            Err(e) => {
                signals::fallback_notice(&e);
                None
            }
        };
        Self::arm_with(net)
    }

    /// As `arm`, with this registration (or none).
    pub(super) fn arm_with(net: Option<signals::Listener>) -> io::Result<Self> {
        RESTORED.store(false, Ordering::SeqCst);
        REDRAW.store(false, Ordering::SeqCst);
        SUSPEND.store(false, Ordering::SeqCst);
        Ok(Self {
            _handlers: os::Handlers::install()?,
            _net: net,
        })
    }
}

impl Drop for Armed {
    fn drop(&mut self) {
        RESTORED.store(!WRITES.load(Ordering::SeqCst), Ordering::SeqCst);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::sync::Mutex;

    // The flags are process-wide; these tests take turns, and so does
    // every other test that reads them.
    pub(in crate::live) static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn a_ctrl_c_typed_to_another_program_is_no_end_and_any_other_end_stays() {
        let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        take();
        // Ctrl+C at sudo's question reached this process too.
        note(130);
        forgive();
        assert!(!pending());
        // The terminal was closed, or Aeon was told to end, meanwhile.
        for end in [129, 143] {
            note(end);
            forgive();
            assert_eq!(take(), Some(end));
        }
        forgive();
        assert_eq!(take(), None);
    }

    #[test]
    fn a_resident_is_not_done_when_its_view_is() {
        let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        drop(Armed::arm_with(None).unwrap());
        assert!(RESTORED.load(Ordering::SeqCst), "the console is put back");
        // It still writes: Windows is not answered before it has ended.
        to_the_end();
        drop(Armed::arm_with(None).unwrap());
        WRITES.store(false, Ordering::SeqCst);
        assert!(!RESTORED.load(Ordering::SeqCst));
    }

    #[test]
    fn first_event_wins_and_is_taken_once() {
        let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(take(), None);
        note(143);
        note(129);
        assert!(pending());
        assert_eq!(take(), Some(143));
        assert!(!pending());
        assert_eq!(take(), None);
    }

    #[cfg(unix)]
    #[test]
    fn signal_handler_records_conventional_status() {
        let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        take();
        os::on_signal(1);
        assert_eq!(take(), Some(129));
        os::on_signal(15);
        assert_eq!(take(), Some(143));
    }

    #[cfg(unix)]
    #[test]
    fn the_posix_path_handles_what_the_view_handles_and_nothing_else() {
        // liminal-net's POSIX pass-through: the handlers here are the
        // receiving end. Each handled signal does what `view_action` says;
        // every other one keeps its POSIX default.
        let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        take();
        for name in signals::testing::POSIX {
            let s = signals::by_name(name).unwrap();
            let handled = os::SIGNALS.contains(&s.number());
            assert_eq!(
                handled,
                matches!(name, "HUP" | "INT" | "TERM" | "WINCH" | "TSTP" | "CONT"),
                "{name}"
            );
            if handled {
                os::on_signal(s.number());
                match signals::view_action(s) {
                    ViewAction::Exit(code) => assert_eq!(take(), Some(code), "{name}"),
                    ViewAction::Redraw | ViewAction::Resume => assert!(take_redraw(), "{name}"),
                    ViewAction::Suspend => assert!(take_suspend(), "{name}"),
                    ViewAction::Ignore => unreachable!(),
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn arming_installs_handlers_and_dropping_restores_the_previous_ones() {
        let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let before: Vec<_> = os::SIGNALS.iter().map(|&s| os::current(s)).collect();
        let ours = os::on_signal as extern "C" fn(i32) as usize;
        let armed = Armed::arm_with(None).unwrap();
        assert!(!RESTORED.load(Ordering::SeqCst));
        for sig in os::SIGNALS {
            assert_eq!(os::current(sig), ours);
        }
        drop(armed);
        assert!(RESTORED.load(Ordering::SeqCst));
        let after: Vec<_> = os::SIGNALS.iter().map(|&s| os::current(s)).collect();
        assert_eq!(after, before);
    }

    #[cfg(windows)]
    #[test]
    fn a_service_does_not_end_when_somebody_signs_out() {
        // The sign-out and the shutdown, of which its manager tells a service.
        for event in [5, 6] {
            assert!(os::counts(event, false));
            assert!(!os::counts(event, true));
        }
        for event in [0, 1, 2] {
            assert!(os::counts(event, true));
        }
    }

    #[cfg(windows)]
    #[test]
    fn console_events_record_conventional_status() {
        let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        take();
        assert_eq!(
            (os::code(0), os::code(1), os::code(2), os::code(5)),
            (130, 149, 129, 129)
        );
        RESTORED.store(true, Ordering::SeqCst);
        assert_eq!(unsafe { os::on_ctrl(2) }, 1);
        assert_eq!(take(), Some(129));
        let armed = Armed::arm_with(None).unwrap();
        assert!(!RESTORED.load(Ordering::SeqCst));
        drop(armed);
        assert!(RESTORED.load(Ordering::SeqCst));
    }

    #[test]
    fn view_returns_through_its_guards_when_an_event_is_pending() {
        // The loop in `view` returns as soon as `pending` is set; every guard
        // then runs exactly once, the console restore before `Armed`'s mark.
        let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        take();
        let order = Mutex::new(Vec::new());
        let polls = (|| {
            let _armed = Armed::arm_with(None).unwrap();
            let _screen = super::super::Screen(|| order.lock().unwrap().push("screen"));
            for poll in 1.. {
                if pending() {
                    order
                        .lock()
                        .unwrap()
                        .push(if RESTORED.load(Ordering::SeqCst) {
                            "early"
                        } else {
                            "loop"
                        });
                    return poll;
                }
                if poll == 3 {
                    note(143);
                }
            }
            unreachable!()
        })();
        assert_eq!(polls, 4);
        assert!(RESTORED.load(Ordering::SeqCst));
        assert_eq!(*order.lock().unwrap(), ["loop", "screen"]);
        assert_eq!(take(), Some(143));
    }

    #[test]
    fn a_hup_through_liminal_net_ends_the_view_with_129() {
        // The full path on either OS: a registered view, a HUP sent through
        // liminal-net's test transport, the view loop leaving at once.
        let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        take();
        let scratch = signals::testing::Scratch::new();
        let pid = 4_100_101;
        let net = signals::Listener::start(scratch.client(), pid, |f: signals::Fire| {
            apply(signals::view_action(f.signal))
        })
        .unwrap();
        let armed = Armed::arm_with(Some(net)).unwrap();
        let sent = scratch
            .client()
            .send(&signals::SignalTarget::Pid(pid), signals::Signal::HUP);
        assert_eq!(sent, signals::Outcome::Delivered(1));
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !pending() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        drop(armed);
        assert_eq!(take(), Some(129));
    }

    #[test]
    fn winch_redraws_tstp_suspends_and_cont_resumes() {
        let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        take();
        take_redraw();
        take_suspend();
        apply(signals::view_action(signals::Signal::WINCH));
        assert!(take_redraw() && !take_redraw());
        apply(signals::view_action(signals::Signal::TSTP));
        assert!(take_suspend() && !take_suspend());
        apply(signals::view_action(signals::Signal::CONT));
        assert!(RESUMED.load(Ordering::SeqCst));
        assert!(take_redraw());
        assert_eq!(take(), None);
    }
}
