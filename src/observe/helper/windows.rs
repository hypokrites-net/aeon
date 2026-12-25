// SPDX-License-Identifier: BSD-3-Clause
//! The helper on Windows. Aeon asks with the system's own prompt; the
//! helper finds from the system who asked, makes one pipe that only that
//! account may read, and writes to the one process that asked. Each end has
//! the system name the process at the other.
#![allow(unsafe_code)]
use super::{BEAT, COMMAND, Line, Reading, code, ended, hello, refusal, serve};
use std::{
    ffi::OsStr,
    fs::File,
    io,
    os::windows::{ffi::OsStrExt, io::FromRawHandle},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation},
    Win32::{
        Foundation::*,
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            },
            GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, OPEN_EXISTING, PIPE_ACCESS_OUTBOUND,
            SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
        },
        System::{
            Com::{
                COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
            },
            Console::FreeConsole,
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe,
                GetNamedPipeClientProcessId, GetNamedPipeServerProcessId, PIPE_READMODE_BYTE,
                PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, PeekNamedPipe,
            },
            Threading::{
                GetCurrentProcess, GetExitCodeProcess, GetProcessId, GetProcessTimes, OpenProcess,
                OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
                QueryFullProcessImageNameW, WaitForSingleObject,
            },
        },
        UI::Shell::{
            SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
            ShellExecuteExW,
        },
    },
};

/// The one name: while a helper lives no second one can make it, and
/// nothing reaches it over the network.
const PIPE: &str = r"\\.\pipe\aeon-admin-helper";
/// How long Aeon waits for the helper's pipe and first record, and the
/// helper for Aeon, once the prompt was answered.
const MEET: Duration = Duration::from_secs(20);
/// How long a helper waits for the one before it to end: that one has up to
/// two beats after its Aeon closed the pipe.
const LEAVE: Duration = Duration::from_secs(3);
/// Others at the pipe that are turned away before the helper gives up.
const STRANGERS: usize = 8;
const GENERIC_READ: u32 = 0x8000_0000;
const WAIT_OBJECT_0: u32 = 0;

/// A handle that is closed when dropped.
struct Handle(HANDLE);
// SAFETY: a handle of the system is a number that any thread may use.
unsafe impl Send for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: owned and closed once.
        unsafe { CloseHandle(self.0) };
    }
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

fn last() -> io::Error {
    io::Error::last_os_error()
}

/// Put Windows' question and wait for the helper it starts. Never on the
/// view's thread. `program` is this program's file by its resolved path, as
/// it was just checked: that path and no other is shown to Windows, so no
/// link that the account can turn stands between the check and the start.
pub(super) fn ask(program: &Path) -> io::Result<Line> {
    // The shell takes a plain path with a drive's letter.
    let plain = program
        .to_str()
        .map(|p| p.strip_prefix(r"\\?\").unwrap_or(p));
    let exe = Path::new(plain.ok_or(io::ErrorKind::InvalidInput)?);
    let folder = exe.parent().ok_or(io::ErrorKind::NotFound)?;
    let (verb, file) = (wide(OsStr::new("runas")), wide(exe.as_os_str()));
    let (word, folder) = (wide(OsStr::new(COMMAND)), wide(folder.as_os_str()));
    // SAFETY: all zeros are a valid start, and every text outlives the call.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    // The process to wait for; no window of the shell on a failure.
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = word.as_ptr();
    info.lpDirectory = folder.as_ptr();
    // No window: the helper shows nothing.
    info.nShow = 0;
    // SAFETY: a filled structure of the right size. The shell may use COM
    // for what it starts, which this thread has for the call and no longer.
    let started = unsafe {
        let com = CoInitializeEx(
            null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        );
        let started = match ShellExecuteExW(&mut info) {
            0 => Err(last()),
            _ => Ok(()),
        };
        if com >= 0 {
            CoUninitialize();
        }
        started
    };
    if let Err(error) = started {
        return Err(match error.raw_os_error() {
            Some(1223) => refusal("Windows' question was answered with no"),
            _ => refusal(format!("Windows did not start the helper ({error})")),
        });
    }
    if info.hProcess.is_null() {
        return Err(refusal("Windows did not say which process it started"));
    }
    let process = Handle(info.hProcess);
    // SAFETY: a process handle that is held.
    let helper = unsafe { GetProcessId(process.0) };
    if helper == 0 {
        return Err(refusal("Windows did not say which process it started"));
    }
    let until = Instant::now() + MEET;
    let name = wide(OsStr::new(PIPE));
    let pipe = loop {
        // SAFETY: a nul-ended name. The server may learn who reads, and
        // nothing more of this process.
        let pipe = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ,
                0,
                null(),
                OPEN_EXISTING,
                SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                null_mut(),
            )
        };
        if pipe != INVALID_HANDLE_VALUE {
            break Handle(pipe);
        }
        // Not there yet (2), or another has it (231, and 5 where it is
        // another account's): this helper says which when it ends.
        let error = last();
        if !matches!(error.raw_os_error(), Some(2 | 5 | 231)) {
            return Err(refusal(format!(
                "the helper's pipe could not be opened ({error})"
            )));
        }
        if !wait(&process, until)? {
            return Err(refusal("the helper did not answer in time"));
        }
    };
    // The system names the process that made the pipe: it must be the one
    // that Windows started for this question.
    let mut server = 0;
    // SAFETY: an open pipe and a place for the number.
    if unsafe { GetNamedPipeServerProcessId(pipe.0, &mut server) } == 0
        || server == 0
        || server != helper
    {
        drop(pipe);
        // Another Aeon's helper, when this one soon ends and says so.
        let soon = Instant::now() + Duration::from_secs(2);
        while wait(&process, soon.min(until))? {}
        return Err(refusal("another program answered at the helper's pipe"));
    }
    // The first record, without waiting for ever on a helper that hangs.
    loop {
        let mut there = 0;
        // SAFETY: an open pipe; only the count of waiting bytes is asked.
        let ok =
            unsafe { PeekNamedPipe(pipe.0, null_mut(), 0, null_mut(), &mut there, null_mut()) };
        if ok == 0 || there as usize >= super::RECORD {
            break;
        }
        if !wait(&process, until)? {
            return Err(refusal("the helper did not answer in time"));
        }
    }
    let raw = pipe.0;
    std::mem::forget(pipe);
    // SAFETY: the handle is open, and the file owns it from here on.
    let mut read = unsafe { File::from_raw_handle(raw) };
    // A helper that gave up closes its pipe a moment before it has ended.
    let (network, disk) = hello(&mut read).map_err(|e| match exit_code(&process, 2000) {
        Some(code) => refusal(ended(Some(code))),
        None if e.kind() == io::ErrorKind::InvalidData => e,
        None => refusal("the helper's pipe closed before it said anything"),
    })?;
    Ok(Line {
        read: Box::new(read),
        network,
        disk,
        guard: Some(Box::new(process)),
    })
}

/// The helper's exit code, once it has ended; `wait` milliseconds for that.
fn exit_code(process: &Handle, wait: u32) -> Option<i32> {
    let mut code = 0;
    // SAFETY: a held process handle and a place for the code.
    let ended = unsafe {
        WaitForSingleObject(process.0, wait) == WAIT_OBJECT_0
            && GetExitCodeProcess(process.0, &mut code) != 0
    };
    ended.then_some(code as i32)
}

/// A moment more for the helper: whether there is time left. An error
/// when it ended, with its reason.
fn wait(process: &Handle, until: Instant) -> io::Result<bool> {
    // SAFETY: a held process handle.
    if unsafe { WaitForSingleObject(process.0, 50) } == WAIT_OBJECT_0 {
        return Err(refusal(ended(exit_code(process, 0))));
    }
    Ok(Instant::now() < until)
}

/// The process that asked for this helper, as the system tells it.
struct AskedBy {
    pid: u32,
    process: Handle,
    /// The account it runs as, in the system's own text form.
    account: String,
}

fn created(process: HANDLE) -> io::Result<u64> {
    // SAFETY: all zeros are valid times, and the pointers live for the call.
    unsafe {
        let mut times: [FILETIME; 4] = std::mem::zeroed();
        let [made, left, kernel, user] = &mut times;
        if GetProcessTimes(process, made, left, kernel, user) == 0 {
            return Err(last());
        }
        Ok(u64::from(times[0].dwHighDateTime) << 32 | u64::from(times[0].dwLowDateTime))
    }
}

fn image(process: HANDLE) -> io::Result<PathBuf> {
    let mut name = vec![0u16; 1 << 15];
    let mut len = name.len() as u32;
    // SAFETY: the buffer is as long as `len` says.
    if unsafe { QueryFullProcessImageNameW(process, 0, name.as_mut_ptr(), &mut len) } == 0 {
        return Err(last());
    }
    let name = String::from_utf16(&name[..len as usize]).map_err(io::Error::other)?;
    std::fs::canonicalize(name)
}

fn account(process: HANDLE) -> io::Result<String> {
    let mut token = null_mut();
    // SAFETY: a held process handle; the token is closed by `Handle`.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return Err(last());
    }
    let token = Handle(token);
    // Eight-byte words, so that what the system writes is aligned.
    let mut user = [0u64; 32];
    let mut len = 0;
    // SAFETY: the buffer is as long as said; it then holds a TOKEN_USER
    // whose SID points into the buffer. The text is freed here.
    unsafe {
        let size = size_of_val(&user) as u32;
        if GetTokenInformation(token.0, TokenUser, user.as_mut_ptr().cast(), size, &mut len) == 0 {
            return Err(last());
        }
        let sid = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let mut text = null_mut();
        if ConvertSidToStringSidW(sid, &mut text) == 0 || text.is_null() {
            return Err(last());
        }
        let len = (0..256).find(|&i| *text.add(i) == 0).unwrap_or(0);
        let said = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        // Digits and hyphens only go into the pipe's rights.
        let plain = |c: char| c.is_ascii_digit() || c == '-' || c == 'S';
        match said.starts_with("S-1-") && said.chars().all(plain) {
            true => Ok(said),
            false => Err(io::ErrorKind::InvalidData.into()),
        }
    }
}

impl AskedBy {
    /// The parent, held open so that its number cannot pass to another:
    /// older than this helper, and this same program file.
    fn find() -> io::Result<Self> {
        // PROCESS_BASIC_INFORMATION: six words, the last one the parent.
        let mut basic = [0_usize; 6];
        // SAFETY: the buffer is as long as said, and lives for the call.
        let status = unsafe {
            let (into, size) = (basic.as_mut_ptr().cast(), size_of_val(&basic) as u32);
            let me = GetCurrentProcess();
            NtQueryInformationProcess(me, ProcessBasicInformation, into, size, null_mut())
        };
        if status != 0 {
            return Err(io::ErrorKind::NotFound.into());
        }
        let parent = basic[5];
        let pid = u32::try_from(parent).map_err(io::Error::other)?;
        let rights = PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
        // SAFETY: a plain call; the handle is closed by `Handle`.
        let process = unsafe { OpenProcess(rights, 0, pid) };
        if process.is_null() {
            return Err(last());
        }
        let process = Handle(process);
        // A number that was given again after the parent left is younger.
        // SAFETY: the pseudo handle of this process.
        if created(process.0)? > created(unsafe { GetCurrentProcess() })? {
            return Err(io::ErrorKind::NotFound.into());
        }
        let mine = std::fs::canonicalize(std::env::current_exe()?)?;
        let theirs = image(process.0)?;
        let same = |a: &PathBuf, b: &PathBuf| {
            a.as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
        };
        if !same(&mine, &theirs) {
            return Err(io::ErrorKind::NotFound.into());
        }
        let account = account(process.0)?;
        Ok(Self {
            pid,
            process,
            account,
        })
    }

    fn gone(&self) -> bool {
        // SAFETY: a held process handle.
        unsafe { WaitForSingleObject(self.process.0, 0) == WAIT_OBJECT_0 }
    }
}

/// One pipe for one reader: it goes out only, only the asking account may
/// open it, and never from another computer.
fn pipe(account: &str) -> io::Result<Handle> {
    // Protected, and the one entry: this account may read.
    let rights = wide(OsStr::new(&format!("D:P(A;;GR;;;{account})")));
    let mut descriptor = null_mut();
    // SAFETY: a nul-ended text; the descriptor is freed below.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            rights.as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(last());
    }
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let name = wide(OsStr::new(PIPE));
    // SAFETY: a nul-ended name and rights that live for the call.
    let made = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_OUTBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            1 << 16,
            0,
            0,
            &security,
        )
    };
    let error = last();
    // SAFETY: allocated by the conversion above, freed once.
    unsafe { LocalFree(descriptor.cast()) };
    match made == INVALID_HANDLE_VALUE {
        true => Err(error),
        false => Ok(Handle(made)),
    }
}

/// Wait for the process that asked, and write to it until the pipe closes.
/// Any other that comes is turned away.
fn write(pipe: Handle, asker: u32, reading: Reading, met: &AtomicBool) -> u8 {
    for _ in 0..STRANGERS {
        // SAFETY: an owned pipe; 535 says that the reader is there already.
        let connected = unsafe { ConnectNamedPipe(pipe.0, null_mut()) } != 0
            || last().raw_os_error() == Some(535);
        let mut client = 0;
        // SAFETY: an owned pipe and a place for the number.
        let named = connected && unsafe { GetNamedPipeClientProcessId(pipe.0, &mut client) } != 0;
        if named && client == asker {
            met.store(true, Ordering::Release);
            let raw = pipe.0;
            std::mem::forget(pipe);
            // SAFETY: the handle is open, and the file owns it from here on.
            let mut out = io::BufWriter::new(unsafe { File::from_raw_handle(raw) });
            let _ = serve(&reading, &mut out, BEAT);
            return 0;
        }
        // SAFETY: an owned pipe.
        unsafe { DisconnectNamedPipe(pipe.0) };
    }
    code::WRONG_CLIENT
}

/// The helper: see the module's first lines for all it does.
pub(super) fn run() -> u8 {
    if !crate::run::deep::elevated() {
        return code::NO_RIGHTS;
    }
    // Its console, if Windows gave it one, is not used.
    // SAFETY: a plain call.
    unsafe { FreeConsole() };
    let Ok(asker) = AskedBy::find() else {
        return code::NO_ASKER;
    };
    // The pipe first: it is also what says that no other helper lives. One
    // that was just told to end has a moment to do so.
    let begun = Instant::now();
    let pipe = loop {
        match pipe(&asker.account) {
            Ok(pipe) => break pipe,
            Err(e) if !matches!(e.raw_os_error(), Some(5 | 231)) => return code::NO_PIPE,
            Err(_) if begun.elapsed() > LEAVE || asker.gone() => return code::ANOTHER,
            Err(_) => thread::sleep(Duration::from_millis(200)),
        }
    };
    // So a session of the fixed name is one that a crash left behind.
    let Ok((reading, session)) = crate::run::deep::helper_events() else {
        return code::NO_SESSION;
    };
    let pid = asker.pid;
    let met = Arc::new(AtomicBool::new(false));
    let there = met.clone();
    let work = move || write(pipe, pid, reading, &there);
    let Ok(writer) = thread::Builder::new().spawn(work) else {
        return code::NO_PIPE;
    };
    // This thread only waits: for the end of the writing, for the end of
    // the Aeon that asked, and not for ever for it to come to the pipe.
    let begun = Instant::now();
    let code = loop {
        if writer.is_finished() {
            break writer.join().unwrap_or(code::NO_PIPE);
        }
        if asker.gone() {
            break 0;
        }
        if !met.load(Ordering::Acquire) && begun.elapsed() > MEET {
            break code::NO_ASKER;
        }
        // SAFETY: a held process handle; the wait ends when Aeon does.
        unsafe { WaitForSingleObject(asker.process.0, 200) };
    };
    // Stop the session before the process ends: it would outlive it.
    drop(session);
    code
}
