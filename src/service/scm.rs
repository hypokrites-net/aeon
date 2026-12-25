// SPDX-License-Identifier: BSD-3-Clause
//! `aeon serve` as a service of Windows: it answers the service manager, says
//! what it does, and ends as it does when a terminal tells it to. And what
//! Windows has under Aeon's name, which is only read here, but for the entry
//! at the sign-in of this account.
#![allow(unsafe_code)]
use super::windows::{Entries, Found, NAME, OWN, run_key};
use crate::sign::windows::wide;
use std::ffi::c_void;
use std::io;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_CALL_NOT_IMPLEMENTED, ERROR_FAILED_SERVICE_CONTROLLER_CONNECT,
    ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA, ERROR_SERVICE_DOES_NOT_EXIST,
    ERROR_SERVICE_SPECIFIC_ERROR, NO_ERROR,
};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, ENUM_SERVICE_STATUS_PROCESSW, EnumServicesStatusExW, OpenSCManagerW,
    OpenServiceW, QUERY_SERVICE_CONFIGW, QueryServiceConfigW, RegisterServiceCtrlHandlerExW,
    SC_ENUM_PROCESS_INFO, SC_HANDLE, SC_MANAGER_CONNECT, SC_MANAGER_ENUMERATE_SERVICE,
    SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_ACTIVE, SERVICE_CONTROL_INTERROGATE,
    SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_QUERY_CONFIG, SERVICE_RUNNING,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STOP_PENDING, SERVICE_STOPPED,
    SERVICE_TABLE_ENTRYW, SERVICE_WIN32, SetServiceStatus, StartServiceCtrlDispatcherW,
};

/// What the service manager is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Starting,
    Running,
    Stopping,
    /// The end, with an error of Windows or 0.
    Stopped(u32),
}

/// How long Windows shall wait for the next word: the end takes 5 seconds at
/// most.
const HINT: u32 = 10_000;

fn status(state: State) -> SERVICE_STATUS {
    let (is, accepts, checkpoint, hint) = match state {
        State::Starting => (SERVICE_START_PENDING, 0, 1, HINT),
        State::Running => (
            SERVICE_RUNNING,
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
            0,
            0,
        ),
        State::Stopping => (SERVICE_STOP_PENDING, 0, 1, HINT),
        State::Stopped(_) => (SERVICE_STOPPED, 0, 0, 0),
    };
    let code = match state {
        State::Stopped(code) => code,
        _ => NO_ERROR,
    };
    SERVICE_STATUS {
        dwServiceType: OWN,
        dwCurrentState: is,
        dwControlsAccepted: accepts,
        dwWin32ExitCode: code,
        dwServiceSpecificExitCode: u32::from(code == ERROR_SERVICE_SPECIFIC_ERROR),
        dwCheckPoint: checkpoint,
        dwWaitHint: hint,
    }
}

/// Whether what is told may be followed by the other: the start and the end
/// come from different threads, and nothing comes after the end.
fn follows(old: Option<State>, new: State) -> bool {
    let rank = |state| match state {
        State::Starting => 0,
        State::Running => 1,
        State::Stopping => 2,
        State::Stopped(_) => 3,
    };
    old.is_none_or(|old| rank(new) > rank(old))
}

/// The handle to tell the service manager by, and what it was told last. None:
/// this is no service.
static TOLD: Mutex<Option<(usize, Option<State>)>> = Mutex::new(None);

pub(crate) fn tell(state: State) {
    let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((handle, last)) = told.as_mut()
        && follows(*last, state)
    {
        *last = Some(state);
        // SAFETY: the handle is this service's, and nothing is told after the
        // end; the status lives through the call.
        unsafe { SetServiceStatus(*handle as _, &status(state)) };
    }
}

/// Whether Windows started this process as a service.
pub(crate) fn manages() -> bool {
    TOLD.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// The end that a process gives itself.
pub(crate) fn ended(fault: bool) -> State {
    State::Stopped(match fault {
        true => ERROR_SERVICE_SPECIFIC_ERROR,
        false => NO_ERROR,
    })
}

/// What the service manager asks: whether it means the end, and the answer.
fn answer(control: u32) -> (bool, u32) {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => (true, NO_ERROR),
        SERVICE_CONTROL_INTERROGATE => (false, NO_ERROR),
        _ => (false, ERROR_CALL_NOT_IMPLEMENTED),
    }
}

unsafe extern "system" fn asked(control: u32, _: u32, _: *mut c_void, _: *mut c_void) -> u32 {
    let (ends, answer) = answer(control);
    if ends {
        tell(State::Stopping);
        crate::live::end();
    }
    answer
}

/// How the end is told: a fault is one, so that Windows starts it anew.
fn code(done: &io::Result<()>) -> u32 {
    match done {
        Ok(()) => NO_ERROR,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => ERROR_ACCESS_DENIED,
        Err(_) => ERROR_SERVICE_SPECIFIC_ERROR,
    }
}

type Body = fn() -> io::Result<()>;
static BODY: OnceLock<Body> = OnceLock::new();

unsafe extern "system" fn service(_: u32, _: *mut windows_sys::core::PWSTR) {
    let name = wide(NAME);
    // SAFETY: the name ends with a zero; the handler lives as long as the
    // program. Windows does not look at the name of a process' only service.
    let handle = unsafe { RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(asked), null()) };
    if handle.is_null() {
        return;
    }
    *TOLD.lock().unwrap_or_else(|e| e.into_inner()) = Some((handle as usize, None));
    tell(State::Starting);
    let done = BODY.get().map_or(Ok(()), |body| body());
    // Whatever is still written is written before Windows hears of the end.
    crate::chain::leave();
    tell(State::Stopped(code(&done)));
}

/// Do `body` as the service that Windows started this process for. False:
/// Windows did not, and nothing is done.
pub(crate) fn run(body: Body) -> io::Result<bool> {
    let _ = BODY.set(body);
    let mut name = wide(NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name.as_mut_ptr(),
            lpServiceProc: Some(service),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: null_mut(),
            lpServiceProc: None,
        },
    ];
    // SAFETY: the table ends with an empty entry and lives through the call,
    // which returns when the service has ended.
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } != 0 {
        return Ok(true);
    }
    let why = io::Error::last_os_error();
    match why.raw_os_error() == Some(ERROR_FAILED_SERVICE_CONTROLLER_CONNECT as i32) {
        true => Ok(false),
        false => Err(why),
    }
}

struct Handle(SC_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: opened here and closed once.
        unsafe { CloseServiceHandle(self.0) };
    }
}

fn handle(handle: SC_HANDLE) -> io::Result<Handle> {
    match handle.is_null() {
        true => Err(io::Error::last_os_error()),
        false => Ok(Handle(handle)),
    }
}

/// A text of Windows up to its zero.
///
/// # Safety
/// It is null, or ends with a zero.
unsafe fn text(from: *const u16) -> String {
    if from.is_null() {
        return String::new();
    }
    // SAFETY: as the caller says.
    unsafe {
        let len = (0..).take_while(|i| *from.add(*i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(from, len))
    }
}

/// The service of Aeon's name, whoever made it. It is only read.
pub(super) fn found() -> io::Result<Option<Found>> {
    // SAFETY: this computer, with the rights to look.
    let manager = handle(unsafe {
        OpenSCManagerW(
            null(),
            null(),
            SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE,
        )
    })?;
    let name = wide(NAME);
    // SAFETY: the manager is open, and the name ends with a zero.
    let service = handle(unsafe { OpenServiceW(manager.0, name.as_ptr(), SERVICE_QUERY_CONFIG) });
    let service = match service {
        Err(e) if e.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) => return Ok(None),
        service => service?,
    };
    let (kind, command) = config(&service)?;
    // Those of the accounts have a number behind the name.
    let pids: Vec<_> = running(&manager)?
        .into_iter()
        .filter(|(is, _)| mine(is))
        .map(|(_, pid)| pid)
        .collect();
    // Only a process of this account says when it began.
    let since = pids.iter().find_map(|pid| began(*pid));
    let per_user = kind & super::windows::PER_USER == super::windows::PER_USER;
    Ok(Some(Found {
        kind,
        command,
        runs: since.is_some() || !per_user && !pids.is_empty(),
        since,
    }))
}

fn mine(name: &str) -> bool {
    let mut parts = name.splitn(2, '_');
    parts
        .next()
        .is_some_and(|first| first.eq_ignore_ascii_case(NAME))
}

fn config(service: &Handle) -> io::Result<(u32, String)> {
    let mut size = 0;
    // SAFETY: without room it only says how much it needs.
    unsafe { QueryServiceConfigW(service.0, null_mut(), 0, &mut size) };
    let why = io::Error::last_os_error();
    if why.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
        return Err(why);
    }
    // Of eight bytes each, so it lies as Windows wants it.
    let mut room = vec![0_u64; (size as usize).div_ceil(8)];
    let into = room.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
    // SAFETY: there is room for `size` bytes, and the texts lie in it.
    unsafe {
        if QueryServiceConfigW(service.0, into, size, &mut size) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(((*into).dwServiceType, text((*into).lpBinaryPathName)))
    }
}

/// The services that run, with their processes.
fn running(manager: &Handle) -> io::Result<Vec<(String, u32)>> {
    let mut all = Vec::new();
    let mut room = vec![0_u64; 1 << 13];
    let mut next = 0;
    loop {
        let (mut needed, mut count) = (0, 0);
        let bytes = (room.len() * 8) as u32;
        // SAFETY: there is room for so many bytes.
        let done = unsafe {
            EnumServicesStatusExW(
                manager.0,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_ACTIVE,
                room.as_mut_ptr().cast(),
                bytes,
                &mut needed,
                &mut count,
                &mut next,
                null(),
            )
        };
        let why = io::Error::last_os_error();
        let more = done == 0 && why.raw_os_error() == Some(ERROR_MORE_DATA as i32);
        if done == 0 && !more {
            return Err(why);
        }
        let rows = room.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>();
        for i in 0..count as usize {
            // SAFETY: Windows wrote so many rows, whose texts lie behind them.
            let (name, status) = unsafe {
                let row = &*rows.add(i);
                (text(row.lpServiceName), row.ServiceStatusProcess)
            };
            if status.dwCurrentState == SERVICE_RUNNING {
                all.push((name, status.dwProcessId));
            }
        }
        if !more {
            return Ok(all);
        }
        if count == 0 {
            room.resize(room.len() + (needed as usize).div_ceil(8), 0);
        }
    }
}

/// When a process of this account began.
fn began(pid: u32) -> Option<String> {
    let ticks = crate::run::started(pid)?;
    let us = i64::try_from(ticks / 10).ok()? - 11_644_473_600_000_000;
    let at = chrono::DateTime::from_timestamp_micros(us)?;
    Some(at.format("%Y-%m-%d %H:%M:%S UTC").to_string())
}

/// Since when `aeon serve` runs for the state dir.
pub(super) fn serves() -> Option<String> {
    let state = crate::history::storage::state_dir().ok()?;
    began(crate::resident::serving(&state)?)
}

/// What Windows starts at the sign-in of this account.
pub(super) struct Run;

fn done(code: u32) -> io::Result<()> {
    match code {
        NO_ERROR => Ok(()),
        code => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

impl Entries for Run {
    fn read(&self) -> io::Result<Option<String>> {
        let (key, name) = (run_key(), wide(NAME));
        let mut room = [0_u16; 2048];
        let mut size = size_of_val(&room) as u32;
        // As it stands there, with no variable filled in.
        let kinds = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;
        // SAFETY: both names end with a zero, and there is room for `size`
        // bytes. Windows ends the text with a zero.
        let code = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                kinds,
                null_mut(),
                room.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if code == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        done(code)?;
        // SAFETY: as above.
        Ok(Some(unsafe { text(room.as_ptr()) }))
    }

    fn write(&self, line: &str) -> io::Result<()> {
        let (key, name, line) = (run_key(), wide(NAME), wide(line));
        let size = size_of_val(&line[..]) as u32;
        // SAFETY: all three end with a zero, and the last has `size` bytes.
        done(unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                line.as_ptr().cast(),
                size,
            )
        })
    }

    fn delete(&self) -> io::Result<()> {
        let (key, name) = (run_key(), wide(NAME));
        // SAFETY: both names end with a zero.
        done(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_service_manager_is_told_what_aeon_does() {
        let of = |state| {
            let s = status(state);
            assert_eq!(s.dwServiceType, OWN);
            (s.dwCurrentState, s.dwControlsAccepted, s.dwWin32ExitCode)
        };
        assert_eq!(of(State::Starting), (SERVICE_START_PENDING, 0, 0));
        let ends = SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN;
        assert_eq!(of(State::Running), (SERVICE_RUNNING, ends, 0));
        assert_eq!(of(State::Stopping), (SERVICE_STOP_PENDING, 0, 0));
        assert!(status(State::Stopping).dwWaitHint > 5_000);
        assert_eq!(of(State::Stopped(5)), (SERVICE_STOPPED, 0, 5));
        // A fault of its own has a number of its own.
        let fault = status(State::Stopped(ERROR_SERVICE_SPECIFIC_ERROR));
        assert_eq!(fault.dwServiceSpecificExitCode, 1);
        assert_eq!(status(State::Stopped(0)).dwServiceSpecificExitCode, 0);
    }

    #[test]
    fn a_stop_and_a_shutdown_mean_the_end_and_nothing_else_does() {
        assert_eq!(answer(SERVICE_CONTROL_STOP), (true, 0));
        assert_eq!(answer(SERVICE_CONTROL_SHUTDOWN), (true, 0));
        assert_eq!(answer(SERVICE_CONTROL_INTERROGATE), (false, 0));
        // A pause, which is not offered.
        assert_eq!(answer(2), (false, ERROR_CALL_NOT_IMPLEMENTED));
    }

    #[test]
    fn nothing_is_told_after_the_end_nor_a_start_after_a_stop() {
        assert!(follows(None, State::Starting));
        assert!(follows(Some(State::Starting), State::Running));
        assert!(follows(Some(State::Starting), State::Stopped(5)));
        // It was told to stop before it was ready.
        assert!(!follows(Some(State::Stopping), State::Running));
        assert!(!follows(Some(State::Stopped(0)), State::Stopping));
        assert!(!follows(Some(State::Stopped(0)), State::Stopped(5)));
    }

    #[test]
    fn a_fault_is_told_as_one_and_an_end_is_none() {
        assert_eq!(code(&Ok(())), 0);
        let rights = io::Error::from(io::ErrorKind::PermissionDenied);
        assert_eq!(code(&Err(rights)), ERROR_ACCESS_DENIED);
        let other = Err(io::Error::other("the view ended by an error"));
        assert_eq!(code(&other), ERROR_SERVICE_SPECIFIC_ERROR);
        // Also when the process ends itself, as something still waits.
        assert_eq!(ended(true), State::Stopped(ERROR_SERVICE_SPECIFIC_ERROR));
        assert_eq!(ended(false), State::Stopped(0));
    }

    /// A process that Windows did not start as a service is told so at once.
    #[test]
    fn a_program_at_a_terminal_is_no_service() {
        fn never() -> io::Result<()> {
            panic!("this is no service")
        }
        assert!(!run(never).unwrap());
        tell(State::Running);
        assert!(!manages());
    }

    #[test]
    fn the_service_of_an_account_has_a_number_behind_the_name() {
        for name in ["Aeon", "aeon", "Aeon_3f2a1"] {
            assert!(mine(name), "{name}");
        }
        for name in ["AeonX", "Aeo", "", "X_Aeon"] {
            assert!(!mine(name), "{name}");
        }
    }

    /// The numbers of the kinds are those of Windows.
    #[test]
    fn the_kinds_are_those_of_windows() {
        use windows_sys::Win32::System::Services as kinds;
        assert_eq!(OWN, kinds::SERVICE_WIN32_OWN_PROCESS);
        assert_eq!(
            super::super::windows::PER_USER,
            kinds::SERVICE_USER_OWN_PROCESS
        );
    }
}
