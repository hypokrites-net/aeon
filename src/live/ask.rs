// SPDX-License-Identifier: BSD-3-Clause
//! The keys' thread, and how it leaves the terminal alone while another
//! program asks on it: sudo, for admin mode. Two readers of one terminal
//! would each get a part of what is typed, a part of a password too.
#![cfg_attr(target_os = "linux", allow(unsafe_code))]
use std::{
    io,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

/// How long the keys' thread may take to say that it reads no more.
const PARK: Duration = Duration::from_secs(2);

/// What the view's thread and the keys' thread agree through.
#[derive(Default)]
pub(super) struct Gate {
    asked: AtomicBool,
    parked: AtomicBool,
    /// The keys' thread hands over what it has read, which may take as
    /// long as the view takes them: it reads nothing meanwhile, and looks
    /// at the gate before it reads again.
    handing: AtomicBool,
}

impl Gate {
    /// Have the keys' thread stop reading, and wait until it says so.
    /// false: it did not, and nobody else may read the terminal.
    pub fn park(&self) -> bool {
        self.parked.store(false, Ordering::SeqCst);
        self.asked.store(true, Ordering::SeqCst);
        let until = Instant::now() + PARK;
        while !(self.parked.load(Ordering::SeqCst) || self.handing.load(Ordering::SeqCst)) {
            if Instant::now() > until {
                self.free();
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    /// The terminal's input is the keys' thread's again.
    pub fn free(&self) {
        self.asked.store(false, Ordering::SeqCst);
    }

    /// Whether the keys are left alone now.
    #[cfg(test)]
    pub(super) fn is_closed(&self) -> bool {
        self.asked.load(Ordering::SeqCst)
    }

    /// The keys' thread: whether it must keep its hands off. It says that
    /// it does.
    fn closed(&self) -> bool {
        let asked = self.asked.load(Ordering::SeqCst);
        if asked {
            self.parked.store(true, Ordering::SeqCst);
        }
        asked
    }
}

/// Read what is typed and hand each byte to `each`, until it says to stop
/// or nothing more comes. `ready` waits a moment for input and says whether
/// there is some; only then, and only while the gate is open, `read` is
/// called.
pub(super) fn pump(
    gate: &Gate,
    mut ready: impl FnMut() -> io::Result<bool>,
    mut read: impl FnMut(&mut [u8]) -> io::Result<usize>,
    mut each: impl FnMut(io::Result<u8>) -> bool,
) {
    let mut buf = [0u8; 256];
    loop {
        if gate.closed() {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        let n = match ready() {
            // Asked again after the wait: what is there now may be meant
            // for the other program.
            Ok(true) if !gate.closed() => read(&mut buf),
            Ok(_) => continue,
            Err(e) => Err(e),
        };
        match n {
            Ok(0) => return,
            Ok(n) => {
                gate.handing.store(true, Ordering::SeqCst);
                let go_on = buf[..n].iter().all(|byte| each(Ok(*byte)));
                gate.handing.store(false, Ordering::SeqCst);
                if !go_on {
                    return;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                each(Err(e));
                return;
            }
        }
    }
}

/// The bytes typed on the terminal, for the keys' thread.
#[cfg(target_os = "linux")]
pub(super) fn typed(gate: &Gate, each: impl FnMut(io::Result<u8>) -> bool) {
    let ready = || {
        let mut input = libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one descriptor that lives for the call.
        match unsafe { libc::poll(&mut input, 1, 50) } {
            n if n < 0 => Err(io::Error::last_os_error()),
            n => Ok(n > 0),
        }
    };
    let read = |buf: &mut [u8]| {
        // SAFETY: the buffer outlives the call; its length bounds the write.
        match unsafe { libc::read(0, buf.as_mut_ptr().cast(), buf.len()) } {
            n if n < 0 => Err(io::Error::last_os_error()),
            n => Ok(n as usize),
        }
    };
    pump(gate, ready, read, each)
}

/// Throw away what was typed on the terminal and not read: what is left of
/// an answer to another program is no key of the view's.
pub(super) fn discard() {
    // SAFETY: a plain call on this process's own input.
    #[cfg(target_os = "linux")]
    unsafe {
        libc::tcflush(0, libc::TCIFLUSH);
    }
}

/// Elsewhere nothing asks on the terminal, and the gate is never closed.
#[cfg(not(target_os = "linux"))]
pub(super) fn typed(gate: &Gate, each: impl FnMut(io::Result<u8>) -> bool) {
    use std::io::Read;
    let mut input = io::stdin().lock();
    pump(gate, || Ok(true), |buf| input.read(buf), each)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn while_the_gate_is_closed_nothing_typed_is_read() {
        let gate = Arc::new(Gate::default());
        // What is typed: taken by whoever reads.
        let typed = Arc::new(Mutex::new(Vec::<u8>::new()));
        let got = Arc::new(Mutex::new(Vec::<u8>::new()));
        let (keys, there, seen) = (gate.clone(), typed.clone(), got.clone());
        let reader = std::thread::spawn(move || {
            let ready = || {
                std::thread::sleep(Duration::from_millis(1));
                Ok(!there.lock().unwrap().is_empty())
            };
            let read = |buf: &mut [u8]| {
                let mut typed = there.lock().unwrap();
                let n = typed.len().min(buf.len());
                buf[..n].copy_from_slice(&typed[..n]);
                typed.drain(..n);
                Ok(n)
            };
            // A zero byte ends the test's thread.
            pump(&keys, ready, read, |byte| {
                let byte = byte.unwrap();
                seen.lock().unwrap().push(byte);
                byte != 0
            })
        });
        let wait = |until: &dyn Fn() -> bool| {
            let end = Instant::now() + Duration::from_secs(10);
            while !until() {
                assert!(Instant::now() < end, "not in time");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        typed.lock().unwrap().extend(b"ab");
        wait(&|| *got.lock().unwrap() == b"ab");
        // Closed: a password typed now stays where it is.
        assert!(gate.park());
        typed.lock().unwrap().extend(b"secret");
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(*got.lock().unwrap(), b"ab");
        assert_eq!(*typed.lock().unwrap(), b"secret");
        // The other program took it; then the keys are the view's again.
        typed.lock().unwrap().clear();
        gate.free();
        typed.lock().unwrap().extend(b"c\0");
        reader.join().unwrap();
        assert_eq!(*got.lock().unwrap(), b"abc\0");
    }

    #[test]
    fn what_is_typed_while_the_gate_closes_is_not_read() {
        use std::cell::Cell;
        let gate = Gate::default();
        let (waits, reads, errors) = (Cell::new(0), Cell::new(0), Cell::new(0));
        // The gate closes while the keys' thread waits for input: what is
        // there after the wait may be the first of a password.
        let ready = || {
            waits.set(waits.get() + 1);
            match waits.get() {
                1 => {
                    gate.asked.store(true, Ordering::SeqCst);
                    Ok(true)
                }
                // After the gate was opened again: the end of the test.
                _ => Err(io::ErrorKind::UnexpectedEof.into()),
            }
        };
        let read = |_: &mut [u8]| {
            reads.set(reads.get() + 1);
            Ok(1)
        };
        std::thread::scope(|scope| {
            // The other program is done once the keys' thread stands still.
            scope.spawn(|| {
                while !gate.parked.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                gate.free();
            });
            pump(&gate, ready, read, |byte| {
                errors.set(errors.get() + usize::from(byte.is_err()));
                true
            });
        });
        assert_eq!((waits.get(), reads.get(), errors.get()), (2, 0, 1));
    }

    #[test]
    fn a_keys_thread_that_waits_for_the_view_reads_nothing_and_does_not_hold_the_question_up() {
        let gate = Arc::new(Gate::default());
        let reads = Arc::new(AtomicBool::new(false));
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (keys, read_again) = (gate.clone(), reads.clone());
        let reader = std::thread::spawn(move || {
            let mut first = true;
            let ready = || Ok(true);
            let read = |buf: &mut [u8]| {
                // The second read is after the view took the first byte.
                if !std::mem::take(&mut first) {
                    read_again.store(true, Ordering::SeqCst);
                    return Ok(0);
                }
                buf[0] = b'x';
                Ok(1)
            };
            // The view does not take the byte before it is told to.
            pump(&keys, ready, read, |_| wait.recv().is_ok());
        });
        // The thread stands with its byte: the gate closes all the same.
        std::thread::sleep(Duration::from_millis(30));
        let before = Instant::now();
        assert!(gate.park());
        assert!(before.elapsed() < PARK);
        // The byte is taken while sudo has the terminal: no read follows.
        go.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(60));
        assert!(!reads.load(Ordering::SeqCst));
        gate.free();
        reader.join().unwrap();
        assert!(reads.load(Ordering::SeqCst));
    }

    #[test]
    fn a_keys_thread_that_does_not_answer_keeps_the_terminal() {
        // Nobody reads: the gate is not closed, and says so.
        let gate = Gate::default();
        let before = Instant::now();
        assert!(!gate.park());
        assert!(before.elapsed() >= PARK);
        assert!(!gate.closed());
    }
}
