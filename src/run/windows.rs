// SPDX-License-Identifier: BSD-3-Clause
//! Windows process tree. The command is suspended, placed in a job with
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, then resumed. When the job cannot be
//! assigned (a parent job forbids nesting), the same tree is tracked by parent
//! id and stopped with `TerminateProcess`.
#![allow(unsafe_code)]
mod list;
mod monitor;
use super::acts::{Level, Standing};
use super::{LiveProc, Sample};
use crate::CpuTicks;
use list::Listed;
/// What the load of the machine is read with (`crate::machine`).
pub(crate) mod system {
    pub(crate) use super::list::{Listed, information, living, word};
    pub(crate) use super::monitor::{physical, read_command};
}
pub(crate) use monitor::{Commands, Os, machine, observed, sample_agents};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::Child;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use windows_sys::Wdk::System::Threading::{
    NtQueryInformationProcess, ProcessBasicInformation, ProcessCommandLineInformation,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, DuplicateHandle, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND,
    ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, FILETIME, STILL_ACTIVE, UNICODE_STRING,
};
use windows_sys::Win32::System::Console::{
    CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT, SetConsoleCtrlHandler,
};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::*;

// The rights to a job, which windows-sys does not have.
const JOB_OBJECT_SET_ATTRIBUTES: u32 = 0x0002;
const JOB_OBJECT_QUERY: u32 = 0x0004;

#[cfg(not(target_pointer_width = "64"))]
compile_error!("aeon run on Windows requires a 64-bit target");

struct Owned(*mut c_void);

impl Owned {
    fn new(handle: *mut c_void) -> io::Result<Self> {
        if handle.is_null() || handle as isize == -1 {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }
    fn raw(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 as isize != -1 {
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// The flags every agent child starts with: suspended (placed in the job
/// first), its own process group, and no console, so that nothing can pop up
/// a window or read `CONIN$`.
pub fn creation_flags() -> u32 {
    CREATE_SUSPENDED | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW
}

/// The stop file of a run: the graceful stop writes it (the child has no
/// console for Ctrl-Break); the child sees its path in `AEON_STOP_FILE`.
pub fn stop_file(run_id: &str) -> std::path::PathBuf {
    let safe: String = run_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    crate::scratch::file(&format!("aeon-stop-{safe}"))
}

/// Ask a run to stop: write its stop file, which says who asks.
pub fn request_stop(path: &std::path::Path) -> io::Result<()> {
    std::fs::write(path, crate::scratch::stop_text(std::process::id()))
}

pub struct Launch {
    stop: std::path::PathBuf,
}

impl Launch {
    pub fn prepare(run_id: &str) -> io::Result<Self> {
        let stop = stop_file(run_id);
        let _ = std::fs::remove_file(&stop);
        Ok(Self { stop })
    }

    pub fn apply(&self, cmd: &mut std::process::Command) {
        cmd.creation_flags(creation_flags());
        cmd.env("AEON_STOP_FILE", &self.stop);
    }

    pub fn contain(self, child: &Child) -> io::Result<Tree> {
        let pid = child.id();
        let process = child.as_raw_handle();
        let job = create_job().and_then(|job| {
            let ok = unsafe { AssignProcessToJobObject(job.raw(), process) };
            if ok == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(job)
            }
        });
        let (mode, label) = match job {
            Ok(job) => (Mode::Job(job), "windows-job"),
            Err(_) => (Mode::Tree, "windows-tree"),
        };
        let root = match member(pid).and_then(|root| resume_primary(pid).map(|()| root)) {
            Ok(root) => root,
            Err(err) => {
                unsafe { TerminateProcess(process, 1) };
                return Err(err);
            }
        };
        Ok(Tree {
            stop: self.stop.clone(),
            mode,
            label,
            root: pid,
            held: Held {
                procs: BTreeMap::from([(pid, root)]),
                ..Held::default()
            },
            peak_memory: 0,
        })
    }

    pub fn abort(self) {}
}

/// How many suspend passes a pause makes before it gives up.
const MAX_PASSES: usize = 64;

/// Repeats `pass` (which returns how many threads it newly acted on) until
/// one acts on none: true then, false after `MAX_PASSES`.
fn until_stable(mut pass: impl FnMut() -> io::Result<usize>) -> io::Result<bool> {
    for _ in 0..MAX_PASSES {
        if pass()? == 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

fn create_job() -> io::Result<Owned> {
    let job = Owned::new(unsafe { CreateJobObjectW(ptr::null_mut(), ptr::null()) })?;
    limit_job(&job, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
    Ok(job)
}

/// A process starts with one thread, which waits to be resumed.
fn resume_primary(pid: u32) -> io::Result<()> {
    match turn_threads(&[pid].into(), false, &mut BTreeSet::new(), &mut Vec::new())? {
        0 => Err(io::Error::other(
            "the suspended process had no thread to resume",
        )),
        _ => Ok(()),
    }
}

enum Mode {
    Job(Owned),
    Tree,
}

/// A process of the run, opened for reading and, if it may be, for ending.
struct Member {
    handle: Owned,
    /// It never changes: one reading does.
    command: Option<String>,
}

fn member(pid: u32) -> io::Result<Member> {
    let read = PROCESS_QUERY_INFORMATION | PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION;
    let open = |access| Owned::new(unsafe { OpenProcess(access, 0, pid) });
    let handle =
        open(read | PROCESS_TERMINATE).or_else(|_| open(PROCESS_QUERY_LIMITED_INFORMATION))?;
    let command = command_line(handle.raw()).or_else(|| image_name(handle.raw()));
    Ok(Member { handle, command })
}

/// No process has this number, or no thread.
fn gone(e: &io::Error) -> bool {
    is(e, ERROR_INVALID_PARAMETER)
}

fn is(e: &io::Error, code: u32) -> bool {
    e.raw_os_error() == Some(code as i32)
}

/// The processes of a run by number, each held open: so long no other process
/// gets its number. One that ended is let go of, and its number with it.
struct Held<H> {
    procs: BTreeMap<u32, H>,
    /// Processor time in ms and bytes of those let go.
    spent: (u64, u64),
    /// The exit codes nobody has asked for yet.
    exits: BTreeMap<u32, i32>,
}

impl<H> Default for Held<H> {
    fn default() -> Self {
        Self {
            procs: BTreeMap::new(),
            spent: (0, 0),
            exits: BTreeMap::new(),
        }
    }
}

impl<H> Held<H> {
    /// Let go of those that ended. The root stays: its number names the run.
    fn release(
        &mut self,
        root: u32,
        code: impl Fn(&H) -> Option<i32>,
        spent: impl Fn(&H) -> (u64, u64),
    ) {
        self.procs.retain(|&pid, handle| {
            let Some(code) = code(handle) else {
                return true;
            };
            self.exits.insert(pid, code);
            if pid != root {
                self.spent = add(self.spent, spent(handle));
            }
            pid == root
        });
    }

    fn totals(&self, spent: impl Fn(&H) -> (u64, u64)) -> (u64, u64) {
        self.procs.values().map(spent).fold(self.spent, add)
    }
}

fn add(a: (u64, u64), b: (u64, u64)) -> (u64, u64) {
    (a.0.saturating_add(b.0), a.1.saturating_add(b.1))
}

/// Processor time in ms and bytes read, written and else moved.
fn spent(member: &Member) -> (u64, u64) {
    let process = member.handle.raw();
    let cpu = times(process).map_or(0, |(_, cpu)| cpu.user.saturating_add(cpu.system));
    (cpu / 10_000, io_bytes(process).unwrap_or(0))
}

pub struct Tree {
    stop: std::path::PathBuf,
    mode: Mode,
    label: &'static str,
    root: u32,
    held: Held<Member>,
    peak_memory: u64,
}

impl Tree {
    pub fn label(&self) -> &'static str {
        self.label
    }

    pub fn root(&self) -> u32 {
        self.root
    }

    /// The exit codes of the processes that ended since the last call.
    pub fn exits(&mut self) -> BTreeMap<u32, i32> {
        std::mem::take(&mut self.held.exits)
    }

    /// The numbers in the job. None when the tree is only told by its parents.
    fn in_job(&self) -> io::Result<BTreeSet<u32>> {
        match &self.mode {
            Mode::Job(job) => Ok(job_pids(job.raw())?.into_iter().collect()),
            Mode::Tree => Ok(BTreeSet::new()),
        }
    }

    /// The run's processes by the parents of the list. One whose parent has
    /// ended stays the run's.
    fn members(&self, list: &BTreeMap<u32, Listed>) -> BTreeSet<u32> {
        let root = self.held.procs.get(&self.root);
        let began = root.and_then(|root| creation(root.handle.raw()));
        let mut pids = descendants(self.root, began, list);
        pids.extend(self.held.procs.keys());
        pids
    }

    pub fn sample(&mut self) -> io::Result<Sample> {
        // In this order: what the job names is listed or has ended, and what
        // ended before the list is let go of with its exit code.
        let mut pids = self.in_job()?;
        let list = list::all()?;
        self.held
            .release(self.root, |m| exit_code(m.handle.raw()), spent);
        pids.extend(self.members(&list));
        pids.remove(&std::process::id());
        let mut live = Vec::new();
        let mut rss_sum = 0_u64;
        for pid in pids {
            let Some(p) = list.get(&pid).filter(|p| p.threads != 0) else {
                continue;
            };
            if !self.holds(pid, p.start) {
                continue;
            }
            rss_sum = rss_sum.saturating_add(p.memory);
            let command = self.held.procs.get(&pid).and_then(|m| m.command.clone());
            live.push(LiveProc {
                pid,
                ppid: p.parent,
                started: Some(p.start),
                command: command.unwrap_or_else(|| p.name.clone()),
            });
        }
        self.peak_memory = self.peak_memory.max(rss_sum);
        let job = match &self.mode {
            Mode::Job(job) => job_totals(job.raw()),
            Mode::Tree => None,
        };
        let (cpu_ms, io_bytes) = job.unwrap_or_else(|| self.held.totals(spent));
        Ok(Sample {
            live,
            cpu_ms,
            peak_memory: self.peak_memory,
            io_bytes,
        })
    }

    /// Pause: every thread of every process in the job suspended.
    /// SuspendThread is per thread, so a thread or process started during a
    /// pass is caught by passes repeated until one finds nothing new.
    pub fn pause(&self) -> io::Result<&'static str> {
        let mut done = BTreeSet::new();
        let mut changed = Vec::new();
        let result = until_stable(|| self.threads(true, &mut done, &mut changed));
        if matches!(result, Ok(true)) {
            return Ok("job threads suspended");
        }
        rollback(changed);
        result?;
        Err(io::Error::other("the job kept starting threads"))
    }

    /// Resume: every thread of every process in the job resumed once.
    pub fn resume(&self) -> io::Result<&'static str> {
        self.threads(false, &mut BTreeSet::new(), &mut Vec::new())?;
        Ok("job threads resumed")
    }

    /// One pass over the job's threads not in `done`; returns how many it
    /// acted on, each then added to `done`.
    fn threads(
        &self,
        suspend: bool,
        done: &mut BTreeSet<u32>,
        changed: &mut Vec<Owned>,
    ) -> io::Result<usize> {
        let pids = match &self.mode {
            Mode::Job(_) => self.in_job()?,
            // A build may have started since the last sample.
            Mode::Tree => self.members(&list::all()?),
        };
        turn_threads(&pids, suspend, done, changed)
    }

    /// The graceful stop: the stop file (no console, so no Ctrl-Break);
    /// the supervisor kills the tree after `GRACE` if it is still alive.
    pub fn graceful(&self) -> io::Result<()> {
        request_stop(&self.stop)
    }

    pub fn kill(&self) -> io::Result<()> {
        match &self.mode {
            Mode::Job(job) => {
                let ok = unsafe { TerminateJobObject(job.raw(), 1) };
                if ok == 0 {
                    let err = io::Error::last_os_error();
                    // The job may already be empty.
                    if is(&err, ERROR_ACCESS_DENIED) {
                        return Ok(());
                    }
                    return Err(err);
                }
                Ok(())
            }
            Mode::Tree => {
                // By handle and never by number: that of one which ended may
                // be another program's now.
                for member in self.held.procs.values().rev() {
                    unsafe { TerminateProcess(member.handle.raw(), 1) };
                }
                Ok(())
            }
        }
    }

    /// Hold the process that was listed with this start; false when it has
    /// ended meanwhile. One that may not be opened lives, as the list says.
    fn holds(&mut self, pid: u32, start: u64) -> bool {
        if self.held.procs.contains_key(&pid) {
            return true;
        }
        match member(pid) {
            Ok(m) => {
                let lives = is_process(m.handle.raw(), start);
                if lives {
                    self.held.procs.insert(pid, m);
                }
                lives
            }
            Err(e) => !gone(&e),
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.stop);
        let _ = self.kill();
    }
}

/// One pass over the threads of these processes that are not in `done`;
/// returns how many it acted on, each then added to `done`.
fn turn_threads(
    pids: &BTreeSet<u32>,
    suspend: bool,
    done: &mut BTreeSet<u32>,
    changed: &mut Vec<Owned>,
) -> io::Result<usize> {
    let snap = Owned::new(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) })?;
    let mut entry = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    if unsafe { Thread32First(snap.raw(), &mut entry) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut acted = 0;
    loop {
        if pids.contains(&entry.th32OwnerProcessID)
            && entry.th32OwnerProcessID != std::process::id()
            && !done.contains(&entry.th32ThreadID)
        {
            let thread = unsafe {
                OpenThread(
                    THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
                    0,
                    entry.th32ThreadID,
                )
            };
            if thread.is_null() {
                let e = io::Error::last_os_error();
                // A thread that exited during enumeration needs no action.
                if !gone(&e) {
                    return Err(e);
                }
            } else {
                let thread = Owned::new(thread)?;
                // A thread number may have changed owners since the snapshot.
                if unsafe { GetProcessIdOfThread(thread.raw()) } != entry.th32OwnerProcessID {
                    return Err(io::Error::other("thread changed owners"));
                }
                let count = unsafe {
                    if suspend {
                        SuspendThread(thread.raw())
                    } else {
                        ResumeThread(thread.raw())
                    }
                };
                if count == u32::MAX {
                    return Err(io::Error::last_os_error());
                }
                if suspend {
                    changed.push(thread);
                }
                done.insert(entry.th32ThreadID);
                acted += 1;
            }
        }
        if unsafe { Thread32Next(snap.raw(), &mut entry) } == 0 {
            break;
        }
    }
    Ok(acted)
}

fn rollback(changed: Vec<Owned>) {
    for thread in changed {
        unsafe { ResumeThread(thread.raw()) };
    }
}

/// Suspends (`on`) or resumes every thread of these processes once. A handle
/// to each keeps its number from being reused; one that is gone is left out.
pub(crate) fn hold(procs: &[(u32, u64)], on: bool) -> io::Result<()> {
    let mut held = Vec::new();
    let mut pids = BTreeSet::new();
    for &(pid, start) in procs {
        if let Some(handle) = exactly(pid, start, 0)? {
            held.push(handle);
            pids.insert(pid);
        }
    }
    let mut done = BTreeSet::new();
    let mut changed = Vec::new();
    let result = until_stable(|| turn_threads(&pids, on, &mut done, &mut changed));
    if matches!(result, Ok(true)) {
        return Ok(());
    }
    rollback(changed);
    result?;
    Err(io::Error::other("its processes kept starting threads"))
}

/// Asks the system to take the memory of each of these processes out of RAM:
/// their working sets are emptied, and the pages go to the page file when
/// something else needs the RAM. How it was done; a process that is gone is
/// left out.
pub(crate) fn trim(procs: &[(u32, u64)]) -> io::Result<&'static str> {
    let (mut done, mut refused) = (0, None);
    for &(pid, start) in procs {
        match exactly(pid, start, PROCESS_SET_QUOTA) {
            // Both sizes at their highest value: as many pages as can be.
            Ok(Some(process)) => {
                let sized =
                    unsafe { SetProcessWorkingSetSize(process.raw(), usize::MAX, usize::MAX) };
                match sized {
                    0 => refused = Some(io::Error::last_os_error()),
                    _ => done += 1,
                }
            }
            Ok(None) => {}
            Err(e) => refused = Some(e),
        }
    }
    match (done, refused) {
        (0, Some(e)) => Err(e),
        (0, None) => Err(io::Error::other("no process of it is left")),
        _ => Ok("its working sets were emptied"),
    }
}

/// The process with this number and start, opened for this too.
fn exactly(pid: u32, start: u64, access: u32) -> io::Result<Option<Owned>> {
    if pid == 0 || pid == std::process::id() {
        return Err(io::Error::other("Aeon does not do this to itself"));
    }
    let access = access | PROCESS_QUERY_LIMITED_INFORMATION;
    match Owned::new(unsafe { OpenProcess(access, 0, pid) }) {
        Ok(handle) => Ok(Some(handle).filter(|h| is_process(h.raw(), start))),
        Err(e) if gone(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Whether the processes are frozen, and their priority.
pub(crate) fn standing(pids: &[u32]) -> BTreeMap<u32, Standing> {
    let list = list::living().unwrap_or_default();
    let one = |pid: u32| {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        let handle = Owned::new(handle).ok()?;
        let level = match unsafe { GetPriorityClass(handle.raw()) } {
            0 => return None,
            IDLE_PRIORITY_CLASS => Level::Idle,
            BELOW_NORMAL_PRIORITY_CLASS => Level::Low,
            NORMAL_PRIORITY_CLASS => Level::Normal,
            _ => Level::High,
        };
        Some(Standing {
            frozen: list.get(&pid).is_some_and(|p| p.suspended),
            level,
            ..Standing::default()
        })
    };
    pids.iter().filter_map(|&p| Some((p, one(p)?))).collect()
}

/// Sets processor and memory priority of a tree and says what could not be
/// set. "High" is the class above normal: the one Windows calls high can keep
/// the desktop from its turn.
pub(crate) fn rank(procs: &[(u32, u64)], level: Level) -> io::Result<Vec<String>> {
    // Memory: 5 is normal and the highest there is, 2 low, 1 very low.
    let (class, memory) = match level {
        Level::High => (ABOVE_NORMAL_PRIORITY_CLASS, 5_u32),
        Level::Normal => (NORMAL_PRIORITY_CLASS, 5),
        Level::Low => (BELOW_NORMAL_PRIORITY_CLASS, 2),
        Level::Idle => (IDLE_PRIORITY_CLASS, 1),
    };
    let (mut slow, mut poor) = (None, None);
    let mut set = 0;
    for &(pid, start) in procs {
        let handle = match exactly(pid, start, PROCESS_SET_INFORMATION) {
            Ok(Some(handle)) => handle,
            Ok(None) => continue,
            Err(e) => {
                slow = slow.or(Some(e));
                continue;
            }
        };
        match unsafe { SetPriorityClass(handle.raw(), class) } {
            0 => slow = slow.or(Some(io::Error::last_os_error())),
            _ => set += 1,
        }
        let info = (&raw const memory).cast();
        match unsafe { SetProcessInformation(handle.raw(), ProcessMemoryPriority, info, 4) } {
            0 => poor = poor.or(Some(io::Error::last_os_error())),
            _ => set += 1,
        }
    }
    let mut notes = Vec::new();
    match (slow, set) {
        (Some(e), 0) => return Err(e),
        (Some(e), _) => notes.push(format!("processor not set for all: {e}")),
        _ => {}
    }
    if let Some(e) = poor {
        notes.push(format!("memory not set for all: {e}"));
    } else if level == Level::High {
        notes.push("memory stays normal, the highest there is".into());
    }
    Ok(notes)
}

/// The job that caps a tree. Any Aeon of this user finds it by the number
/// and start of the tree's first process.
fn cap_name((pid, start): (u32, u64)) -> Vec<u16> {
    let name = format!("Global\\aeon-slow-{pid}-{start}");
    name.encode_utf16().chain([0]).collect()
}

/// Caps these processes, and what they start later, at a share of the whole
/// computer, or lifts that. The job lies within the one of `aeon run`, if any.
///
/// A job loses its name with the last handle to it, though its limit stays:
/// so each process of the tree gets a handle, which may only be read with,
/// and a later Aeon can still find the cap to lift it.
pub(crate) fn cap(
    key: (u32, u64),
    procs: &[(u32, u64)],
    percent: Option<u8>,
) -> io::Result<Vec<String>> {
    let name = cap_name(key);
    let Some(percent) = percent else {
        let access = JOB_OBJECT_SET_ATTRIBUTES | JOB_OBJECT_QUERY;
        return match Owned::new(unsafe { OpenJobObjectW(access, 0, name.as_ptr()) }) {
            Ok(job) => cap_job(&job, None).map(|()| Vec::new()),
            // The system had refused the cap.
            Err(e) if is(&e, ERROR_FILE_NOT_FOUND) => Ok(Vec::new()),
            Err(e) => Err(e),
        };
    };
    let job = Owned::new(unsafe { CreateJobObjectW(ptr::null_mut(), name.as_ptr()) })?;
    // What could leave its job before still can.
    limit_job(&job, JOB_OBJECT_LIMIT_BREAKAWAY_OK)?;
    cap_job(&job, Some(percent))?;
    let access = PROCESS_SET_QUOTA | PROCESS_TERMINATE | PROCESS_DUP_HANDLE;
    let (mut inside, mut refused) = (0, None);
    for &(pid, start) in procs {
        let process = match exactly(pid, start, access) {
            Ok(Some(process)) => process,
            Ok(None) => continue,
            Err(e) => {
                refused = Some(e);
                continue;
            }
        };
        let mut member = 0;
        unsafe { IsProcessInJob(process.raw(), job.raw(), &mut member) };
        if member != 0 {
            inside += 1;
            continue;
        }
        // The handle first: no process is capped without the way back.
        let mut theirs = ptr::null_mut();
        let given = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                job.raw(),
                process.raw(),
                &mut theirs,
                JOB_OBJECT_QUERY,
                0,
                0,
            )
        };
        if given == 0 || unsafe { AssignProcessToJobObject(job.raw(), process.raw()) } == 0 {
            refused = Some(io::Error::last_os_error());
            continue;
        }
        inside += 1;
    }
    match (refused, inside) {
        (Some(e), 0) => Err(e),
        (Some(_), _) => Ok(vec!["the system left a part of it without the cap".into()]),
        _ => Ok(Vec::new()),
    }
}

fn cap_job(job: &Owned, percent: Option<u8>) -> io::Result<()> {
    // Enabled and hard, in hundredths of a percent of all processors.
    let rate = match percent {
        Some(p) => [
            JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
            u32::from(p) * 100,
        ],
        None => [0, 0],
    };
    set_job(job, JobObjectCpuRateControlInformation, &rate)
}

fn limit_job(job: &Owned, flags: JOB_OBJECT_LIMIT) -> io::Result<()> {
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = flags;
    set_job(job, JobObjectExtendedLimitInformation, &info)
}

fn set_job<T>(job: &Owned, class: JOBOBJECTINFOCLASS, info: &T) -> io::Result<()> {
    let (info, size) = (ptr::from_ref(info).cast(), size_of::<T>() as u32);
    match unsafe { SetInformationJobObject(job.raw(), class, info, size) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// The run's process tree by the parents of the list. A process that began
/// before the parent it names is not that one's child: the number was reused
/// after its real parent had ended. A parent not in the list may be it.
/// `began` is the start of the root itself, whose number is held.
fn descendants(root: u32, began: Option<u64>, list: &BTreeMap<u32, Listed>) -> BTreeSet<u32> {
    let mut children: BTreeMap<u32, Vec<(u32, u64)>> = BTreeMap::new();
    for (pid, p) in list {
        children.entry(p.parent).or_default().push((*pid, p.start));
    }
    let mut out = BTreeSet::new();
    let mut stack = vec![(root, began)];
    while let Some((pid, parent)) = stack.pop() {
        if !out.insert(pid) {
            continue;
        }
        let kids = children.get(&pid).into_iter().flatten();
        let own = kids.filter(|(_, start)| parent.is_none_or(|parent| parent <= *start));
        stack.extend(own.map(|&(kid, start)| (kid, Some(start))));
    }
    out
}

/// When a process started, in FILETIME ticks, if it may be opened.
pub(crate) fn started(pid: u32) -> Option<u64> {
    let handle =
        Owned::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) }).ok()?;
    creation(handle.raw())
}

pub(super) fn boot_ms() -> u64 {
    super::condition::clock().saturating_sub(unsafe { GetTickCount64() })
}

/// A creation time counts from 1601, whatever the start of the machine.
pub(crate) fn boot_id() -> String {
    String::new()
}

/// Ends the process with this number and start, and no other: the start is
/// read from the handle that ends it, which keeps the number from being
/// reused. False when that process is gone.
pub(crate) fn end_process(pid: u32, start: u64, force: bool) -> io::Result<bool> {
    if pid == 0 || pid == std::process::id() {
        return Err(io::Error::other("Aeon does not end itself"));
    }
    if !force {
        // No console and no window: only the run's stop file can ask.
        return Ok(started(pid) == Some(start));
    }
    let Some(handle) = exactly(pid, start, PROCESS_TERMINATE)? else {
        return Ok(false);
    };
    if unsafe { TerminateProcess(handle.raw(), 1) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(true)
}

/// Whether the process behind this handle began then and still runs.
fn is_process(handle: *mut c_void, start: u64) -> bool {
    creation(handle) == Some(start) && exit_code(handle).is_none()
}

/// When the process started, and its processor time, in FILETIME ticks.
fn times(process: *mut c_void) -> io::Result<(u64, CpuTicks)> {
    let mut t = [FILETIME::default(); 4];
    let [create, exit, kernel, user] = &mut t;
    if unsafe { GetProcessTimes(process, create, exit, kernel, user) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let [create, _, kernel, user] = t.map(filetime);
    let cpu = CpuTicks {
        user,
        system: kernel,
    };
    Ok((create, cpu))
}

fn creation(process: *mut c_void) -> Option<u64> {
    times(process).ok().map(|(start, _)| start)
}

fn job_pids(job: *mut c_void) -> io::Result<Vec<u32>> {
    let mut cap = 64_usize;
    loop {
        let bytes = 8 + cap * size_of::<usize>();
        let mut buf = vec![0_u8; bytes];
        let ok = unsafe {
            QueryInformationJobObject(
                job,
                JobObjectBasicProcessIdList,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            let err = io::Error::last_os_error();
            if is(&err, ERROR_MORE_DATA) && cap < 100_000 {
                cap = cap.saturating_mul(2);
                continue;
            }
            return Err(err);
        }
        let assigned = u32::from_le_bytes(buf[0..4].try_into().unwrap());
        let listed = u32::from_le_bytes(buf[4..8].try_into().unwrap());
        if assigned > listed && cap < assigned as usize && cap < 100_000 {
            cap = assigned as usize;
            continue;
        }
        let mut pids = Vec::new();
        let listed = listed.min((buf.len().saturating_sub(8) / size_of::<usize>()) as u32);
        for i in 0..listed as usize {
            let start = 8 + i * size_of::<usize>();
            let end = start + size_of::<usize>();
            let pid = usize::from_le_bytes(buf[start..end].try_into().unwrap()) as u32;
            if pid != 0 {
                pids.push(pid);
            }
        }
        return Ok(pids);
    }
}

/// The processes held together with this one.
pub(crate) fn mates() -> Vec<u32> {
    job_pids(ptr::null_mut()).unwrap_or_default()
}

/// Processor time in ms, and bytes read, written and else moved, of all
/// processes the job ever had.
fn job_totals(job: *mut c_void) -> Option<(u64, u64)> {
    let mut info = JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION::default();
    let ok = unsafe {
        QueryInformationJobObject(
            job,
            JobObjectBasicAndIoAccountingInformation,
            (&raw mut info).cast(),
            size_of_val(&info) as u32,
            ptr::null_mut(),
        )
    };
    let times = [info.BasicInfo.TotalUserTime, info.BasicInfo.TotalKernelTime];
    let ticks = times.map(|t| t.max(0) as u64);
    (ok != 0).then(|| ((ticks[0] + ticks[1]) / 10_000, moved(&info.IoInfo)))
}

fn filetime(value: FILETIME) -> u64 {
    (u64::from(value.dwHighDateTime) << 32) | u64::from(value.dwLowDateTime)
}

fn moved(io: &IO_COUNTERS) -> u64 {
    let read = io.ReadTransferCount;
    read.saturating_add(io.WriteTransferCount)
        .saturating_add(io.OtherTransferCount)
}

fn io_bytes(process: *mut c_void) -> Option<u64> {
    let mut counters = IO_COUNTERS::default();
    let ok = unsafe { GetProcessIoCounters(process, &mut counters) };
    (ok != 0).then(|| moved(&counters))
}

fn exit_code(process: *mut c_void) -> Option<i32> {
    let mut code = 0_u32;
    if unsafe { GetExitCodeProcess(process, &mut code) } == 0 || code == STILL_ACTIVE as u32 {
        return None;
    }
    Some(code as i32)
}

fn command_line(process: *mut c_void) -> Option<String> {
    let class = ProcessCommandLineInformation;
    let mut needed = 0_u32;
    unsafe { NtQueryInformationProcess(process, class, ptr::null_mut(), 0, &mut needed) };
    let mut buf = vec![0_u8; (needed as usize).min(1 << 20)];
    let (into, len) = (buf.as_mut_ptr().cast(), buf.len() as u32);
    let status = unsafe { NtQueryInformationProcess(process, class, into, len, &mut needed) };
    // A UNICODE_STRING, whose address lies in this buffer.
    let text = || {
        let length = list::word(&buf, 0, 2).ok()? as usize;
        let at = (list::word(&buf, 8, 8).ok()? as usize).checked_sub(buf.as_ptr() as usize)?;
        buf.get(at..at.checked_add(length)?).map(wide)
    };
    let text = (status == 0).then(text).flatten();
    text.filter(|text| !text.is_empty())
        .or_else(|| peb_parameter(process, 0x70))
        .map(|text| super::log::bound_command(&text))
}

fn wide(bytes: &[u8]) -> String {
    let units = bytes.as_chunks::<2>().0.iter();
    let units: Vec<_> = units.map(|b| u16::from_le_bytes(*b)).collect();
    let text = String::from_utf16_lossy(&units);
    text.trim_end_matches('\0').to_owned()
}

/// A UNICODE_STRING inside the x64 RTL_USER_PROCESS_PARAMETERS at `offset`
/// (0x38 CurrentDirectory.DosPath, 0x70 CommandLine, 0xB0 WindowTitle). Needs
/// PROCESS_VM_READ; any failed read gives None.
fn peb_parameter(process: *mut c_void, offset: usize) -> Option<String> {
    // PROCESS_BASIC_INFORMATION, whose second word is the address of the PEB.
    let mut info = [0_usize; 6];
    let (into, size) = (info.as_mut_ptr().cast(), size_of_val(&info) as u32);
    let class = ProcessBasicInformation;
    let status = unsafe { NtQueryInformationProcess(process, class, into, size, ptr::null_mut()) };
    if status != 0 || info[1] == 0 {
        return None;
    }
    let mut params = [0; 8];
    read_mem(process, info[1] + 0x20, &mut params)?;
    let params = usize::from_le_bytes(params);
    // Its length, the room it has, and its address.
    let mut header = [0; size_of::<UNICODE_STRING>()];
    read_mem(process, params.checked_add(offset)?, &mut header)?;
    let mut text = vec![0; u16::from_le_bytes([header[0], header[1]]) as usize];
    let at = usize::from_le_bytes(header[8..].try_into().ok()?);
    read_mem(process, at, &mut text)?;
    Some(wide(&text)).filter(|text| !text.is_empty())
}

pub(super) fn current_directory(process: *mut c_void) -> Option<String> {
    peb_parameter(process, 0x38)
}

pub(super) fn window_title(process: *mut c_void) -> Option<String> {
    peb_parameter(process, 0xB0)
}

fn read_mem(process: *mut c_void, at: usize, buf: &mut [u8]) -> Option<()> {
    let (at, into) = (at as *const c_void, buf.as_mut_ptr().cast());
    let mut got = 0;
    let ok = unsafe { ReadProcessMemory(process, at, into, buf.len(), &mut got) };
    (ok != 0 && got == buf.len()).then_some(())
}

fn image_name(process: *mut c_void) -> Option<String> {
    let mut buf = [0_u16; 1024];
    let mut len = buf.len() as u32;
    if unsafe { QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut len) } == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

/// What the console told Aeon.
struct Console {
    stop: AtomicBool,
    /// Its window closes: Windows ends Aeon some five seconds later, or as
    /// soon as the event is answered.
    closing: AtomicBool,
}

impl Console {
    const fn new() -> Self {
        Self {
            stop: AtomicBool::new(false),
            closing: AtomicBool::new(false),
        }
    }

    /// Answer an event; on a closing window only after `wait`, in which the
    /// run is stopped and Aeon ends by itself.
    fn hear(&self, event: u32, wait: impl FnOnce(Duration)) {
        // A sign-out and a shutdown end Aeon the same way.
        let ends = [CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT];
        let closing = ends.contains(&event);
        self.closing.fetch_or(closing, Ordering::SeqCst);
        self.stop.store(true, Ordering::SeqCst);
        if closing {
            wait(Duration::from_millis(4500));
        }
    }

    fn closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }
}

static CONSOLE: Console = Console::new();

unsafe extern "system" fn on_ctrl(event: u32) -> i32 {
    CONSOLE.hear(event, std::thread::sleep);
    1
}

/// Whether the window Aeon runs in is closing.
pub(super) fn closing() -> bool {
    CONSOLE.closing()
}

pub struct StopGuard;

impl StopGuard {
    pub fn arm() -> io::Result<Self> {
        // While the window closes, the handler holds a lock of the console,
        // and the next run stops at once.
        if closing() {
            return Ok(Self);
        }
        CONSOLE.stop.store(false, Ordering::SeqCst);
        let ok = unsafe { SetConsoleCtrlHandler(Some(on_ctrl), 1) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self)
    }
}

impl Drop for StopGuard {
    fn drop(&mut self) {
        if !closing() {
            unsafe { SetConsoleCtrlHandler(Some(on_ctrl), 0) };
        }
    }
}

/// Signals come through liminal-net only.
pub(super) fn take_received() -> Vec<(crate::signals::Signal, Option<u32>)> {
    Vec::new()
}

pub fn stop_requested() -> bool {
    CONSOLE.stop.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_reused_parent_pid_does_not_adopt_an_older_process() {
        let list = |edge| {
            BTreeMap::from([
                (10, listed(1, 1000)),
                (20, listed(10, 1100)),
                (30, listed(20, 1200)),
                (40, listed(20, edge)),
            ])
        };
        // 10 is the run; 20 its test shell (pid reused: an Edge started
        // long before it still names 20 as parent); 30 a real child of 20.
        let run = Some(1000);
        assert_eq!(descendants(10, run, &list(50)), [10, 20, 30].into());
        // A real browser child (started after its parent) stays in the tree.
        assert!(descendants(10, run, &list(1300)).contains(&40));
    }

    fn listed(parent: u32, start: u64) -> Listed {
        Listed {
            parent,
            start,
            ..Listed::default()
        }
    }

    #[test]
    fn descendants_handle_empty_cycles_and_a_root_that_is_not_listed() {
        assert_eq!(descendants(9, None, &BTreeMap::new()), [9].into());
        let mut list = BTreeMap::from([(1, listed(2, 9)), (2, listed(1, 9)), (3, listed(2, 9))]);
        assert_eq!(descendants(1, Some(9), &list), [1, 2, 3].into());
        list.remove(&1);
        assert_eq!(descendants(1, None, &list), [1, 2, 3].into());
        // The number of the root was another's when 2 began.
        assert_eq!(descendants(1, Some(10), &list), [1].into());
    }

    use super::*;

    /// The numbers held are those a stop ends: that of an ended process may be
    /// a stranger's by then.
    #[test]
    fn an_ended_process_is_let_go_of_with_its_number_and_its_work_counts() {
        // Exit code, processor time and bytes.
        type Fake = (Option<i32>, u64, u64);
        let code = |p: &Fake| p.0;
        let spent = |p: &Fake| (p.1, p.2);
        let mut held = Held::<Fake> {
            procs: BTreeMap::from([(1, (None, 1, 10)), (2, (Some(3), 2, 20))]),
            ..Default::default()
        };
        held.release(1, code, spent);
        assert_eq!(held.procs.keys().collect::<Vec<_>>(), [&1]);
        assert_eq!(std::mem::take(&mut held.exits), BTreeMap::from([(2, 3)]));
        assert_eq!(held.totals(spent), (3, 30));
        // Another process with the number of the one that ended.
        held.procs.insert(2, (None, 4, 40));
        held.release(1, code, spent);
        assert!(held.exits.is_empty(), "an end is told once");
        assert_eq!(held.totals(spent), (7, 70));
        // The root's number stays the run's, and its work counts once.
        held.procs.insert(1, (Some(0), 1, 10));
        held.release(1, code, spent);
        held.release(1, code, spent);
        assert!(held.procs.contains_key(&1));
        assert_eq!(held.exits, BTreeMap::from([(1, 0)]));
        assert_eq!(held.totals(spent), (7, 70));
    }

    /// The pause gap: threads started while a pass runs are caught by the
    /// next pass; the pause ends only on a pass that finds none new.
    #[test]
    fn a_pause_repeats_its_pass_until_no_thread_is_new() {
        // Threads 1-3 exist; 4 and 5 start during the first pass, 6 during
        // the second.
        let mut suspended = BTreeSet::new();
        let mut seen = vec![vec![1, 2, 3], vec![1, 2, 3, 4, 5], vec![1, 2, 3, 4, 5, 6]].into_iter();
        let mut passes = 0;
        assert!(
            until_stable(|| {
                passes += 1;
                let listed = seen.next().unwrap_or_default();
                Ok(listed.into_iter().filter(|t| suspended.insert(*t)).count())
            })
            .unwrap()
        );
        assert_eq!(passes, 4);
        assert_eq!(
            suspended.into_iter().collect::<Vec<_>>(),
            vec![1, 2, 3, 4, 5, 6]
        );
        assert!(!until_stable(|| Ok(1)).unwrap(), "a job that never settles");
    }

    #[test]
    fn job_limit_struct_is_accepted() {
        let job = create_job().expect("CreateJobObject");
        assert_eq!(job_totals(job.raw()), Some((0, 0)));
    }
}

#[cfg(test)]
mod stop_tests {
    use super::*;

    /// Windows ends the program when a closing window is answered: the run has
    /// to be over by then.
    #[test]
    fn a_closing_window_waits_for_a_quick_stop() {
        let console = Console::new();
        console.hear(0, |_| panic!("Ctrl-C needs no wait"));
        assert!(console.stop.load(Ordering::SeqCst));
        assert!(!console.closing());
        for event in [CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT] {
            let console = Console::new();
            let mut waited = Duration::ZERO;
            console.hear(event, |time| {
                assert!(console.stop.load(Ordering::SeqCst), "asked before the wait");
                assert!(console.closing() && crate::run::CLOSING_GRACE * 2 < time);
                waited = time;
            });
            assert!((4..5).contains(&waited.as_secs()));
        }
    }

    #[test]
    fn bench_children_have_no_console() {
        assert_ne!(creation_flags() & CREATE_NO_WINDOW, 0);
        assert_ne!(creation_flags() & CREATE_SUSPENDED, 0);
        let launch = Launch::prepare("t-no-console").unwrap();
        let mut cmd = std::process::Command::new("nothing-is-started");
        launch.apply(&mut cmd);
        let env: Vec<_> = cmd.get_envs().collect();
        assert!(env.iter().any(|(k, v)| *k == "AEON_STOP_FILE"
            && v.is_some_and(|v| std::path::Path::new(v) == stop_file("t-no-console"))));
    }

    #[test]
    fn the_graceful_stop_writes_the_stop_file() {
        let path = stop_file("t/graceful stop");
        assert!(!path.to_string_lossy().contains(' '));
        let _ = std::fs::remove_file(&path);
        request_stop(&path).unwrap();
        assert!(path.is_file());
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, format!("stop\n{}\n", std::process::id()));
        std::fs::remove_file(&path).unwrap();
    }
}

#[cfg(test)]
mod boundary_tests {
    use super::*;

    #[test]
    fn stop_file_sanitizes_each_character() {
        for (input, expected) in [
            ("", "aeon-stop-"),
            ("A9-z", "aeon-stop-A9-z"),
            ("../x y\\\u{e9}", "aeon-stop-___x_y__"),
        ] {
            let path = stop_file(input);
            assert_eq!(path.parent(), crate::scratch::file("x").parent());
            assert_eq!(path.file_name().unwrap(), expected);
        }
    }

    #[test]
    fn launch_sets_expected_environment_and_flags() {
        assert_eq!(creation_flags(), 0x0800_0204);
        let launch = Launch::prepare("boundary-test").unwrap();
        let mut command = std::process::Command::new("unused");
        launch.apply(&mut command);
        let value = command
            .get_envs()
            .find(|(key, _)| *key == "AEON_STOP_FILE")
            .unwrap()
            .1
            .unwrap();
        assert_eq!(std::path::Path::new(value), stop_file("boundary-test"));
        launch.abort();
    }

    /// Asked of this process, which nothing here ends.
    /// On an empty job: no process is capped here.
    #[test]
    fn a_cap_is_found_again_by_its_name_and_lifted() {
        let key = (std::process::id(), 7);
        let name = cap_name(key);
        let rate = |job: &Owned| {
            let mut rate = [0_u32; 2];
            let info = (&raw mut rate).cast();
            let len = &mut 0;
            let ok = unsafe {
                QueryInformationJobObject(
                    job.raw(),
                    JobObjectCpuRateControlInformation,
                    info,
                    8,
                    len,
                )
            };
            assert_ne!(ok, 0);
            rate
        };
        // Lifting what is not there is no error.
        assert_eq!(cap(key, &[], None).unwrap(), Vec::<String>::new());
        let held = unsafe { CreateJobObjectW(ptr::null_mut(), name.as_ptr()) };
        let held = Owned::new(held).unwrap();
        cap(key, &[], Some(25)).unwrap();
        assert_eq!(rate(&held), [5, 2500]);
        cap(key, &[], Some(50)).unwrap();
        assert_eq!(rate(&held)[1], 5000);
        cap(key, &[], None).unwrap();
        assert_eq!(rate(&held)[0], 0);
        assert!(cap(key, &[(std::process::id(), 1)], Some(5)).is_err());
    }

    #[test]
    fn this_process_is_not_frozen_and_never_held() {
        let own = std::process::id();
        let is = standing(&[own, 3]);
        assert_eq!(is.keys().copied().collect::<Vec<_>>(), [own]);
        assert!(!is[&own].frozen);
        let start = started(own).unwrap();
        assert!(hold(&[(own, start)], true).is_err());
        assert_eq!(rank(&[], Level::Low).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn both_ways_to_a_command_line_give_this_process_its_own() {
        let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ;
        let own = unsafe { OpenProcess(access, 0, std::process::id()) };
        let own = Owned::new(own).unwrap();
        let command = command_line(own.raw()).unwrap();
        assert_eq!(peb_parameter(own.raw(), 0x70).unwrap(), command);
        let args = crate::split_windows(&command);
        assert!(args.into_iter().eq(std::env::args()));
    }

    #[test]
    fn another_start_is_another_process() {
        let own = std::process::id();
        let handle = Owned::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, own) });
        let handle = handle.unwrap();
        let start = started(own).unwrap();
        assert!(is_process(handle.raw(), start));
        assert!(!is_process(handle.raw(), start + 1));
        assert!(end_process(own, start, true).is_err());
    }
}
