// SPDX-License-Identifier: BSD-3-Clause
//! The resident's connection on Windows: a named pipe that only this account
//! may open, for local clients, and of which the resident has the first
//! instance. A pipe ends with its process, so a dead one leaves nothing.
#![allow(unsafe_code)]
use super::Line;
use crate::sign::windows::{account, named, wide, with_rights};
use std::io;
use std::os::windows::io::IntoRawHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, GENERIC_READ,
    GENERIC_WRITE, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, LocalFree,
    SetHandleInformation, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
use windows_sys::Win32::Security::{OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
};
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeServerProcessId, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CreateEventW, INFINITE,
    SetEvent, WaitForMultipleObjects,
};

struct Owned(HANDLE);

// SAFETY: a handle of Windows may be used from every thread.
unsafe impl Send for Owned {}
// SAFETY: as above.
unsafe impl Sync for Owned {}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: opened here and closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// An event that stays set once it is.
fn event() -> io::Result<Owned> {
    // SAFETY: no name and no rights of its own.
    let made = unsafe { CreateEventW(null(), 1, 0, null()) };
    match made.is_null() {
        true => Err(io::Error::last_os_error()),
        false => Ok(Owned(made)),
    }
}

fn name(state: &Path) -> io::Result<Vec<u16>> {
    let mark = super::mark(&account()?, state);
    Ok(wide(format!(r"\\.\pipe\aeon-top-{mark}")))
}

/// One end of the pipe. Reading and writing go on beside each other, so
/// neither waits for the other.
pub struct Conn {
    pipe: Owned,
    /// Set by [`Line::close`]: whoever waits here stops.
    shut: Owned,
    writing: Mutex<()>,
}

impl Conn {
    fn new(pipe: Owned) -> io::Result<Self> {
        Ok(Self {
            pipe,
            shut: event()?,
            writing: Mutex::default(),
        })
    }

    /// The process that made the pipe.
    pub fn server(&self) -> Option<u32> {
        let mut pid = 0;
        // SAFETY: the pipe is open, and the number has its place.
        let known = unsafe { GetNamedPipeServerProcessId(self.pipe.0, &mut pid) };
        (known != 0).then_some(pid)
    }

    /// One read or write that `start` begins: until it is done, `limit`
    /// milliseconds are over, or the connection is closed here.
    fn one(&self, limit: u32, start: impl FnOnce(*mut OVERLAPPED) -> i32) -> io::Result<usize> {
        let done = event()?;
        // SAFETY: zeros are an OVERLAPPED that nothing is under way with.
        let mut state: OVERLAPPED = unsafe { std::mem::zeroed() };
        state.hEvent = done.0;
        if start(&mut state) == 0 {
            let why = io::Error::last_os_error();
            if why.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(why);
            }
            let both = [done.0, self.shut.0];
            // SAFETY: two handles that live through the call.
            let first = unsafe { WaitForMultipleObjects(2, both.as_ptr(), 0, limit) };
            if first != WAIT_OBJECT_0 {
                // SAFETY: the pipe, and the state of this operation alone.
                unsafe { CancelIoEx(self.pipe.0, &state) };
            }
        }
        let mut count = 0;
        // SAFETY: it waits for the end of the operation, so `state` and the
        // caller's buffer outlive it.
        match unsafe { GetOverlappedResult(self.pipe.0, &state, &mut count, 1) } {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(count as usize),
        }
    }
}

impl Line for Conn {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let len = buf.len().min(u32::MAX as usize) as u32;
        let (pipe, to) = (self.pipe.0, buf.as_mut_ptr());
        // SAFETY: `buf` has room for `len` bytes and lives until `one` ends.
        self.one(INFINITE, |state| unsafe {
            ReadFile(pipe, to, len, null_mut(), state)
        })
    }

    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        let _turn = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let limit = super::WRITES.as_millis() as u32;
        let mut rest = bytes;
        while !rest.is_empty() {
            let len = rest.len().min(u32::MAX as usize) as u32;
            let (pipe, from) = (self.pipe.0, rest.as_ptr());
            // SAFETY: `rest` has `len` bytes and lives until `one` ends.
            let wrote = self.one(limit, |state| unsafe {
                WriteFile(pipe, from, len, null_mut(), state)
            })?;
            if wrote == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            rest = &rest[wrote..];
        }
        Ok(())
    }

    fn close(&self) {
        // SAFETY: the event lives as long as `self`.
        unsafe { SetEvent(self.shut.0) };
    }
}

/// Where a resident listens.
pub struct Door {
    name: Vec<u16>,
    rights: String,
    /// The instance that the next caller connects to.
    next: Option<Owned>,
}

fn instance(name: &[u16], rights: &str, first: bool) -> io::Result<Owned> {
    with_rights(rights, |attributes| {
        let only = match first {
            true => FILE_FLAG_FIRST_PIPE_INSTANCE,
            false => 0,
        };
        let open = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | only;
        let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        // SAFETY: the name ends with a zero, and both live through the call.
        let made = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                open,
                mode,
                PIPE_UNLIMITED_INSTANCES,
                1 << 16,
                1 << 16,
                0,
                attributes,
            )
        };
        match made == INVALID_HANDLE_VALUE {
            true => Err(io::Error::last_os_error()),
            false => Ok(Owned(made)),
        }
    })
}

impl Door {
    /// An error when a resident of this state folder lives: only the first
    /// instance of the pipe is made here.
    pub fn open(state: &Path) -> io::Result<Self> {
        // The pipe's name is that of the whole path, which only a folder that
        // is there has.
        std::fs::create_dir_all(state)?;
        let account = account()?;
        // This account alone, and nothing inherited.
        let rights = format!("O:{account}D:P(A;;GA;;;{account})");
        let name = name(state)?;
        let next = Some(instance(&name, &rights, true)?);
        Ok(Self { name, rights, next })
    }

    pub fn accept(&mut self) -> io::Result<Conn> {
        let pipe = match self.next.take() {
            Some(pipe) => pipe,
            // None is left of ours, so again nobody else's may be there.
            None => instance(&self.name, &self.rights, true)?,
        };
        let done = event()?;
        // SAFETY: zeros are an OVERLAPPED that nothing is under way with.
        let mut state: OVERLAPPED = unsafe { std::mem::zeroed() };
        state.hEvent = done.0;
        // SAFETY: the pipe and `state` live until the connection is there.
        if unsafe { ConnectNamedPipe(pipe.0, &mut state) } == 0 {
            let why = io::Error::last_os_error();
            let code = why.raw_os_error().unwrap_or_default() as u32;
            let mut count = 0;
            let waited = code == ERROR_IO_PENDING
                // SAFETY: it waits for the end, so `state` outlives it.
                && unsafe { GetOverlappedResult(pipe.0, &state, &mut count, 1) } != 0;
            if !waited && code != ERROR_PIPE_CONNECTED {
                // Who called has left already, and this instance is of no use
                // to the next one: a new one, before this is closed.
                self.next = instance(&self.name, &self.rights, false).ok();
                return Err(why);
            }
        }
        // Before this one is given away, so the pipe is never without one.
        self.next = instance(&self.name, &self.rights, false).ok();
        Conn::new(pipe)
    }
}

/// Whose the pipe is.
fn owner(pipe: &Owned) -> io::Result<String> {
    let (mut owner, mut descriptor): (PSID, PSECURITY_DESCRIPTOR) = (null_mut(), null_mut());
    // SAFETY: the handle is open; the result is freed below.
    let failed = unsafe {
        GetSecurityInfo(
            pipe.0,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        )
    };
    if failed != 0 {
        return Err(io::Error::from_raw_os_error(failed as i32));
    }
    // SAFETY: the owner lies in the descriptor, which is freed once after.
    unsafe {
        let owner = named(owner);
        LocalFree(descriptor);
        owner
    }
}

/// The pipe of this account's resident. One that another account made is
/// refused, whatever it lets this account do.
pub fn connect(state: &Path) -> io::Result<Conn> {
    let name = name(state)?;
    // The other end learns who this is, and may not act as this account.
    let flags = FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION;
    // SAFETY: the name ends with a zero and lives through the call.
    let pipe = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            null(),
            OPEN_EXISTING,
            flags,
            null_mut(),
        )
    };
    if pipe == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let pipe = Owned(pipe);
    if owner(&pipe)? != account()? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Conn::new(pipe)
}

/// Start `program` without a window.
pub fn start(program: &Path, args: &[&str], home: Option<&Path>) -> io::Result<()> {
    let mut command = crate::quiet::command(program);
    command.args(args);
    if let Some(home) = home {
        command.current_dir(home);
    }
    begin(&mut command).map(drop)
}

/// Start `command` without a window, in a process group of its own, and
/// outside the job of the caller where the job lets a process leave; whether
/// it did.
pub fn begin(command: &mut Command) -> io::Result<(Child, bool)> {
    let own = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;
    let apart = command.creation_flags(own | CREATE_BREAKAWAY_FROM_JOB);
    match apart.spawn() {
        Err(why) if why.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
            Ok((command.creation_flags(own).spawn()?, false))
        }
        begun => Ok((begun?, true)),
    }
}

/// What this process prints goes nowhere from here on, and who read it hears
/// its end.
pub fn hush() -> io::Result<()> {
    for end in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        let nowhere = std::fs::File::options().write(true).open("NUL")?;
        // SAFETY: the new handle stays open. The old one is this process' own
        // and closed once: every later write asks for the handle again.
        unsafe {
            let old = GetStdHandle(end);
            if SetStdHandle(end, nowhere.into_raw_handle()) == 0 {
                return Err(io::Error::last_os_error());
            }
            if !old.is_null() && old != INVALID_HANDLE_VALUE {
                CloseHandle(old);
            }
        }
    }
    Ok(())
}

/// A program that is started gets none of this process' own three ends beside
/// the ones that are meant for it: it would keep them open.
pub fn keep_ends() {
    for end in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: it changes a flag of a handle of this process; one that is
        // none is an error without an effect.
        unsafe { SetHandleInformation(GetStdHandle(end), HANDLE_FLAG_INHERIT, 0) };
    }
}

pub fn clear(_: &Path) {}
