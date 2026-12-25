// SPDX-License-Identifier: BSD-3-Clause
//! A program of a benchmark with everything it starts: it ends with the
//! benchmark, also after Ctrl+C.
use super::host::{self, StopGuard};
use std::io;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The hold on a program and its children. Dropping it ends them all, and so
/// does the end of Aeon.
pub(crate) struct Tree(host::Tree);

// SAFETY: it holds kernel handles, which any thread of the process may use.
#[cfg(windows)]
#[allow(unsafe_code)]
unsafe impl Send for Tree {}

impl Tree {
    pub fn kill(&self) -> io::Result<()> {
        self.0.kill()
    }
}

/// Start `cmd` held together with its children.
pub(crate) fn spawn(cmd: &mut Command) -> io::Result<(Child, Tree)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let hold = host::Launch::prepare(&format!("bench-{}-{n}", std::process::id()))?;
    hold.apply(cmd);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            hold.abort();
            return Err(e);
        }
    };
    let held = hold.contain(&child).and_then(|tree| match tree.label() {
        // Without a job, children of children could get away.
        "windows-tree" => Err(io::Error::other("cannot hold the program's children")),
        _ => Ok(tree),
    });
    match held {
        Ok(tree) => Ok((child, Tree(tree))),
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(e)
        }
    }
}

static WATCHED: AtomicBool = AtomicBool::new(false);

/// While it lives, Ctrl+C and a request to end do not end Aeon at once:
/// [`stopped`] tells of them, so that the benchmark ends its programs first.
pub(crate) struct Watch {
    _guard: StopGuard,
}

impl Watch {
    pub fn start() -> io::Result<Self> {
        let _guard = StopGuard::arm()?;
        WATCHED.store(true, Ordering::SeqCst);
        Ok(Self { _guard })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        WATCHED.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
thread_local! {
    /// A request to end that only the test on this thread sees.
    pub(crate) static STOP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn stopped() -> bool {
    #[cfg(test)]
    if STOP.get() {
        return true;
    }
    WATCHED.load(Ordering::SeqCst) && host::stop_requested()
}
