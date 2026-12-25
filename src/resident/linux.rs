// SPDX-License-Identifier: BSD-3-Clause
//! The resident's connection on Linux: a socket in the state folder that only
//! this user reaches, and a lock that tells a living resident from what a dead
//! one left.
#![allow(unsafe_code)]
use super::Line;
use std::fs::{self, File, Permissions};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Mutex;

fn uid() -> u32 {
    // SAFETY: it reads a number of this process and cannot fail.
    unsafe { libc::getuid() }
}

/// The user at the other end.
fn peer(stream: &UnixStream) -> io::Result<u32> {
    let mut who = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the socket is open, and the kernel writes at most `len` bytes
    // into `who`.
    let got = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut who).cast(),
            &mut len,
        )
    };
    match got {
        0 => Ok(who.uid),
        _ => Err(io::Error::last_os_error()),
    }
}

fn folder(state: &Path) -> PathBuf {
    state.join("resident")
}

fn socket(state: &Path) -> PathBuf {
    folder(state).join("top.sock")
}

pub struct Conn {
    stream: UnixStream,
    writing: Mutex<()>,
}

impl Conn {
    /// Only with this user at the other end.
    fn new(stream: UnixStream) -> io::Result<Self> {
        if peer(&stream)? != uid() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        stream.set_write_timeout(Some(super::WRITES))?;
        Ok(Self {
            stream,
            writing: Mutex::default(),
        })
    }
}

impl Line for Conn {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        (&self.stream).read(buf)
    }

    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        let _turn = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        (&self.stream).write_all(bytes)
    }

    fn close(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// Where a resident listens. The lock is held as long as the process lives.
pub struct Door {
    listener: UnixListener,
    _lock: File,
}

impl Door {
    /// An error when a resident of this state folder lives.
    pub fn open(state: &Path) -> io::Result<Self> {
        let dir = folder(state);
        let mut make = fs::DirBuilder::new();
        make.recursive(true).mode(0o700).create(&dir)?;
        let about = fs::symlink_metadata(&dir)?;
        if !about.is_dir() || about.uid() != uid() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if about.mode() & 0o077 != 0 {
            fs::set_permissions(&dir, Permissions::from_mode(0o700))?;
        }
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("lock"))?;
        if lock.try_lock().is_err() {
            return Err(io::ErrorKind::AddrInUse.into());
        }
        let path = socket(state);
        // A dead one's: the living one holds the lock.
        match fs::remove_file(&path) {
            Err(why) if why.kind() != io::ErrorKind::NotFound => return Err(why),
            _ => {}
        }
        let listener = UnixListener::bind(&path)?;
        fs::set_permissions(&path, Permissions::from_mode(0o600))?;
        Ok(Self {
            listener,
            _lock: lock,
        })
    }

    pub fn accept(&mut self) -> io::Result<Conn> {
        Conn::new(self.listener.accept()?.0)
    }
}

pub fn connect(state: &Path) -> io::Result<Conn> {
    Conn::new(UnixStream::connect(socket(state))?)
}

/// Start `program` in a session of its own.
pub fn start(program: &Path, args: &[&str], home: Option<&Path>) -> io::Result<()> {
    let mut command = crate::quiet::command(program);
    command.args(args);
    if let Some(home) = home {
        command.current_dir(home);
    }
    begin(&mut command).map(drop)
}

/// Start `command` in a session of its own, so no terminal's end reaches it;
/// and whether it is free of what holds the caller.
pub fn begin(command: &mut Command) -> io::Result<(Child, bool)> {
    unsafe extern "C" {
        fn setsid() -> i32;
    }
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            setsid();
            Ok(())
        });
    }
    Ok((command.spawn()?, true))
}

/// What this process prints goes nowhere from here on, and who read it hears
/// its end.
pub fn hush() -> io::Result<()> {
    let nowhere = File::options().write(true).open("/dev/null")?;
    for end in [1, 2] {
        // SAFETY: a plain call on two numbers, of which the first is open.
        if unsafe { libc::dup2(nowhere.as_raw_fd(), end) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// A program that is started has other ends in the place of this one's.
pub fn keep_ends() {}

/// The socket of the resident that ends now; it holds the lock still.
pub fn clear(state: &Path) {
    let _ = fs::remove_file(socket(state));
}
