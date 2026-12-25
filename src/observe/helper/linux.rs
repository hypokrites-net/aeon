// SPDX-License-Identifier: BSD-3-Clause
//! The helper on Linux. Aeon starts it through sudo, called by its full
//! path and with `-k`, so that sudo asks every time and keeps the password
//! for nothing else. The helper's output is an unnamed pipe that only the
//! asking Aeon holds; its input is nothing.
#![allow(unsafe_code)]
use super::{BEAT, COMMAND, Line, Reading, Seen, code, ended, hello, refusal, serve};
use crate::observe::{linux, netlink::Proc, place};
use std::{
    fs::File,
    io,
    os::{
        fd::FromRawFd,
        linux::net::SocketAddrExt,
        unix::{
            fs::{FileTypeExt, MetadataExt},
            net::{SocketAddr, UnixDatagram},
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// How long a helper waits for the one before it to end.
const LEAVE: Duration = Duration::from_secs(3);

/// Where sudo is, by its full path: never the one a search path names.
const SUDO: [&str; 3] = ["/usr/bin/sudo", "/bin/sudo", "/run/wrappers/bin/sudo"];
pub(super) const NO_SUDO: &str = "Admin mode asks for root's rights with sudo, and there is none at /usr/bin/sudo that only root can change";
/// What sudo asks with: who asks, and for what.
const QUESTION: &str = "Aeon admin mode (a helper that only reads), password for %p: ";
/// The name that only one helper at a time can have. It is no file.
const ONE: &[u8] = b"aeon-admin-helper";

/// The system's sudo: root's own program that gives root's rights, where
/// only root can change it.
pub(super) fn sudo() -> Option<PathBuf> {
    SUDO.into_iter().find_map(|path| {
        let file = std::fs::canonicalize(path).ok()?;
        let meta = std::fs::metadata(&file).ok()?;
        let gives = meta.is_file() && meta.uid() == 0 && meta.mode() & 0o4000 != 0;
        (gives && place::of(&file).is_ok()).then_some(file)
    })
}

/// Waits for sudo once the pipe is closed, so that none is left behind.
struct Reaped(Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.wait();
    }
}

/// Have sudo ask on the terminal, and wait for its answer. The view has
/// put its screen away and leaves the keys alone meanwhile. `program` is
/// this program's file by its resolved path, as it was just checked.
pub(super) fn ask(program: &Path) -> io::Result<Line> {
    let sudo = sudo().ok_or_else(|| refusal(NO_SUDO))?;
    // No variable goes along. Its input is nothing, so sudo takes the
    // terminal for its question only; what it has to say goes there too.
    let mut child = Command::new(sudo)
        .args(["-k", "-p", QUESTION, "--"])
        .arg(program)
        .arg(COMMAND)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let mut out = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
    match hello(&mut out) {
        Ok((network, disk)) => Ok(Line {
            read: Box::new(out),
            network,
            disk,
            guard: Some(Box::new(Reaped(child))),
        }),
        Err(_) => {
            drop(out);
            Err(refusal(refused(child.wait()?.code())))
        }
    }
}

/// Why sudo's command ended before the helper said that it reads.
fn refused(code: Option<i32>) -> String {
    match code {
        // sudo's own code for a password that was not given or not right,
        // and for a user it does not allow.
        Some(1) => "sudo did not give the rights".into(),
        code => ended(code),
    }
}

/// The helper: the kernel's process events, written as numbers to the pipe
/// that sudo's caller gave it.
pub(super) fn run() -> u8 {
    // SAFETY: a plain call that cannot fail.
    if unsafe { libc::geteuid() } != 0 {
        return code::NO_RIGHTS;
    }
    // It writes to a pipe that somebody made for it, and to nothing else.
    // SAFETY: descriptor 1 is this process's output; the file is never
    // dropped, so it is not closed twice.
    let out = std::mem::ManuallyDrop::new(unsafe { File::from_raw_fd(1) });
    if !out.metadata().is_ok_and(|m| m.file_type().is_fifo()) {
        return code::NO_ASKER;
    }
    // One at a time: the name is taken while a helper lives, and the
    // system frees it when that one ends, however it ends.
    let Ok(name) = SocketAddr::from_abstract_name(ONE) else {
        return code::NO_PIPE;
    };
    // One that was just told to end has up to two beats to do so.
    let begun = Instant::now();
    let _one = loop {
        match UnixDatagram::bind_addr(&name) {
            Ok(one) => break one,
            Err(e) if e.kind() != io::ErrorKind::AddrInUse => return code::NO_PIPE,
            Err(_) if begun.elapsed() > LEAVE => return code::ANOTHER,
            Err(_) => thread::sleep(Duration::from_millis(200)),
        }
    };
    let Ok(socket) = linux::socket() else {
        return code::NO_SESSION;
    };
    let (tx, events) = mpsc::sync_channel(4096);
    let lost = Arc::new(AtomicBool::new(false));
    let flag = lost.clone();
    let listen = move || {
        linux::each(socket, |item| {
            let seen = match item {
                Proc::Lost => {
                    flag.store(true, Ordering::Release);
                    return true;
                }
                // What it is, Aeon reads itself.
                Proc::Exec(pid) => Seen::Start { pid, parent: 0 },
                Proc::Exit(pid) => Seen::Exit(pid),
            };
            match tx.try_send(seen) {
                Ok(()) => {}
                Err(mpsc::TrySendError::Full(_)) => flag.store(true, Ordering::Release),
                Err(mpsc::TrySendError::Disconnected(_)) => return false,
            }
            true
        })
    };
    if thread::Builder::new().spawn(listen).is_err() {
        return code::NO_SESSION;
    }
    let reading = Reading {
        events,
        lost,
        counters: Arc::default(),
        // The bytes of each program are not read on Linux yet.
        network: false,
        disk: false,
    };
    // Until the pipe is closed: Aeon turned the mode off, ended or was
    // killed, and the beat finds that within a second.
    let _ = serve(&reading, &mut io::BufWriter::new(&*out), BEAT);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sudo_is_called_by_its_full_path_and_asks_every_time() {
        assert!(SUDO.iter().all(|path| path.starts_with('/')));
        assert!(QUESTION.contains("only reads"));
        assert_eq!(refused(Some(1)), "sudo did not give the rights");
        assert_eq!(
            refused(Some(code::ANOTHER.into())),
            ended(Some(code::ANOTHER.into()))
        );
        // Where the tests run it is found, and it is root's.
        if let Some(sudo) = sudo() {
            assert!(
                SUDO.iter()
                    .any(|path| { std::fs::canonicalize(path).is_ok_and(|file| file == sudo) })
            );
        }
    }

    #[test]
    fn without_root_the_helper_ends_at_once_and_reads_nothing() {
        // Where the tests are root's, no helper is started by them.
        // SAFETY: a plain call that cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        // The first check ends it.
        assert_eq!(run(), code::NO_RIGHTS);
    }
}
