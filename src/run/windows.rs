// SPDX-License-Identifier: BSD-3-Clause
//! Windows process tree. The command is suspended, placed in a job with
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, then resumed. When the job cannot be
//! assigned (a parent job forbids nesting), the same tree is tracked by parent
//! id and stopped with `TerminateProcess`.
#![allow(unsafe_code)]
mod monitor;
use super::{LiveProc, Sample};
pub(crate) use monitor::{observed, sample_agents};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::Child;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

const CREATE_SUSPENDED: u32 = 0x0000_0004;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
const JOB_OBJECT_BASIC_AND_IO: u32 = 8;
const JOB_OBJECT_EXTENDED_LIMIT: u32 = 9;
const JOB_OBJECT_BASIC_PROCESS_ID_LIST: u32 = 3;
const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
const PROCESS_VM_READ: u32 = 0x0010;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const PROCESS_TERMINATE: u32 = 0x0001;
const THREAD_SUSPEND_RESUME: u32 = 0x0002;
const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
const TH32CS_SNAPTHREAD: u32 = 0x0000_0004;
const STILL_ACTIVE: u32 = 259;
/// The child gets no console (the standing rule: CREATE_NO_WINDOW
/// everywhere), so nothing can pop a window or read `CONIN$`.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const PROCESS_BASIC_INFORMATION: u32 = 0;
const PROCESS_COMMAND_LINE: u32 = 60;

#[cfg(not(target_pointer_width = "64"))]
compile_error!("aeon run on Windows requires a 64-bit target");

#[repr(C)]
struct BasicLimit {
    per_process_user_time: i64,
    per_job_user_time: i64,
    limit_flags: u32,
    _pad: u32,
    min_ws: usize,
    max_ws: usize,
    active_process_limit: u32,
    _pad2: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[repr(C)]
struct IoCounters {
    read_ops: u64,
    write_ops: u64,
    other_ops: u64,
    read_bytes: u64,
    write_bytes: u64,
    other_bytes: u64,
}

#[repr(C)]
struct ExtendedLimit {
    basic: BasicLimit,
    io: IoCounters,
    process_memory: usize,
    job_memory: usize,
    peak_process: usize,
    peak_job: usize,
}

#[repr(C)]
struct BasicAccounting {
    total_user: i64,
    total_kernel: i64,
    period_user: i64,
    period_kernel: i64,
    page_faults: u32,
    total_processes: u32,
    active_processes: u32,
    total_terminated: u32,
}

#[repr(C)]
struct BasicAndIo {
    basic: BasicAccounting,
    io: IoCounters,
}

#[repr(C)]
struct ProcessBasicInformation {
    exit_status: i32,
    _pad: u32,
    peb: *mut u8,
    affinity: usize,
    base_priority: i32,
    _pad2: u32,
    pid: usize,
    parent: usize,
}

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    _pad: u32,
    buffer: *const u16,
}

#[repr(C)]
struct ProcessEntry32W {
    size: u32,
    cnt_usage: u32,
    pid: u32,
    default_heap_id: usize,
    module_id: u32,
    threads: u32,
    parent: u32,
    pri_class_base: i32,
    flags: u32,
    exe_file: [u16; 260],
}

#[repr(C)]
struct ThreadEntry32 {
    size: u32,
    cnt_usage: u32,
    thread_id: u32,
    owner: u32,
    base_pri: i32,
    delta_pri: i32,
    flags: u32,
}

#[repr(C)]
struct MemoryCounters {
    cb: u32,
    page_faults: u32,
    peak_working_set: usize,
    working_set: usize,
    quota_peak_paged: usize,
    quota_paged: usize,
    quota_peak_nonpaged: usize,
    quota_nonpaged: usize,
    pagefile: usize,
    peak_pagefile: usize,
}

#[repr(C)]
struct Filetime {
    low: u32,
    high: u32,
}

const _: () = {
    assert!(size_of::<BasicLimit>() == 64);
    assert!(size_of::<ExtendedLimit>() == 144);
    assert!(size_of::<BasicAccounting>() == 48);
    assert!(size_of::<BasicAndIo>() == 96);
    assert!(size_of::<ProcessBasicInformation>() == 48);
    assert!(size_of::<UnicodeString>() == 16);
};

#[allow(non_snake_case)]
unsafe extern "system" {
    fn CreateJobObjectW(attrs: *mut c_void, name: *const u16) -> *mut c_void;
    fn SetInformationJobObject(job: *mut c_void, class: u32, info: *const c_void, len: u32) -> i32;
    fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
    fn TerminateJobObject(job: *mut c_void, exit_code: u32) -> i32;
    fn QueryInformationJobObject(
        job: *mut c_void,
        class: u32,
        info: *mut c_void,
        len: u32,
        ret: *mut u32,
    ) -> i32;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
    fn OpenThread(access: u32, inherit: i32, tid: u32) -> *mut c_void;
    fn ResumeThread(thread: *mut c_void) -> u32;
    fn SuspendThread(thread: *mut c_void) -> u32;
    fn TerminateProcess(process: *mut c_void, exit_code: u32) -> i32;
    fn GetExitCodeProcess(process: *mut c_void, code: *mut u32) -> i32;
    fn GetProcessTimes(
        process: *mut c_void,
        create: *mut Filetime,
        exit: *mut Filetime,
        kernel: *mut Filetime,
        user: *mut Filetime,
    ) -> i32;
    fn K32GetProcessMemoryInfo(process: *mut c_void, counters: *mut MemoryCounters, cb: u32)
    -> i32;
    fn GetProcessIoCounters(process: *mut c_void, counters: *mut IoCounters) -> i32;
    fn QueryFullProcessImageNameW(
        process: *mut c_void,
        flags: u32,
        name: *mut u16,
        size: *mut u32,
    ) -> i32;
    fn ReadProcessMemory(
        process: *mut c_void,
        base: *const u8,
        buffer: *mut u8,
        size: usize,
        read: *mut usize,
    ) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
    fn Process32FirstW(snap: *mut c_void, entry: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(snap: *mut c_void, entry: *mut ProcessEntry32W) -> i32;
    fn Thread32First(snap: *mut c_void, entry: *mut ThreadEntry32) -> i32;
    fn Thread32Next(snap: *mut c_void, entry: *mut ThreadEntry32) -> i32;
    fn SetConsoleCtrlHandler(
        handler: Option<unsafe extern "system" fn(u32) -> i32>,
        add: i32,
    ) -> i32;
}

#[link(name = "ntdll")]
#[allow(non_snake_case)]
unsafe extern "system" {
    fn NtQueryInformationProcess(
        process: *mut c_void,
        class: u32,
        info: *mut c_void,
        len: u32,
        ret: *mut u32,
    ) -> i32;
}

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
/// first), its own process group, and no console.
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
    std::env::temp_dir().join(format!("aeon-stop-{safe}"))
}

/// Ask a run to stop: write its stop file.
pub fn request_stop(path: &std::path::Path) -> io::Result<()> {
    std::fs::write(path, b"stop\n")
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
        if let Err(err) = resume_primary(pid) {
            unsafe { TerminateProcess(process, 1) };
            return Err(err);
        }
        Ok(Tree {
            stop: self.stop.clone(),
            mode,
            label,
            root: pid,
            handles: BTreeMap::new(),
            cpu_ms: BTreeMap::new(),
            io_bytes: BTreeMap::new(),
            exits: BTreeMap::new(),
            peak_memory: 0,
            seen: BTreeSet::new(),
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
    let mut info: ExtendedLimit = unsafe { std::mem::zeroed() };
    info.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let ok = unsafe {
        SetInformationJobObject(
            job.raw(),
            JOB_OBJECT_EXTENDED_LIMIT,
            (&raw const info).cast(),
            size_of::<ExtendedLimit>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

fn resume_primary(pid: u32) -> io::Result<()> {
    let snap = Owned::new(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) })?;
    let mut entry: ThreadEntry32 = unsafe { std::mem::zeroed() };
    entry.size = size_of::<ThreadEntry32>() as u32;
    if unsafe { Thread32First(snap.raw(), &mut entry) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut resumed = false;
    loop {
        if entry.owner == pid {
            let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.thread_id) };
            if !thread.is_null() {
                let prev = unsafe { ResumeThread(thread) };
                unsafe { CloseHandle(thread) };
                resumed |= prev != u32::MAX;
            }
        }
        entry.size = size_of::<ThreadEntry32>() as u32;
        if unsafe { Thread32Next(snap.raw(), &mut entry) } == 0 {
            break;
        }
    }
    if resumed {
        Ok(())
    } else {
        Err(io::Error::other(
            "the suspended process had no thread to resume",
        ))
    }
}

enum Mode {
    Job(Owned),
    Tree,
}

pub struct Tree {
    stop: std::path::PathBuf,
    mode: Mode,
    label: &'static str,
    root: u32,
    handles: BTreeMap<u32, Owned>,
    cpu_ms: BTreeMap<u32, u64>,
    io_bytes: BTreeMap<u32, u64>,
    exits: BTreeMap<u32, i32>,
    peak_memory: u64,
    seen: BTreeSet<u32>,
}

impl Tree {
    pub fn label(&self) -> &'static str {
        self.label
    }

    pub fn root(&self) -> u32 {
        self.root
    }

    pub fn sample(&mut self) -> io::Result<Sample> {
        let briefs = process_briefs()?;
        let mut pids = descendants(self.root, &briefs, created_at);
        if let Mode::Job(job) = &self.mode {
            for pid in job_pids(job.raw())? {
                pids.insert(pid);
            }
        }
        pids.retain(|pid| *pid != 0 && *pid != std::process::id());
        for pid in &pids {
            self.ensure(*pid);
            self.seen.insert(*pid);
        }
        let mut live = Vec::new();
        let mut rss_sum = 0_u64;
        for pid in &pids {
            let raw = self.handles.get(pid).map(|handle| handle.raw());
            let command = raw
                .and_then(|raw| command_line(raw).or_else(|| image_name(raw)))
                .or_else(|| briefs.get(pid).map(|brief| brief.exe.clone()))
                .unwrap_or_default();
            let ppid = raw
                .and_then(parent_pid)
                .or_else(|| briefs.get(pid).map(|brief| brief.parent))
                .unwrap_or(0);
            if let Some(raw) = raw {
                if let Some(ms) = cpu_ms(raw) {
                    self.cpu_ms.insert(*pid, ms);
                }
                if let Some(bytes) = io_bytes(raw) {
                    self.io_bytes.insert(*pid, bytes);
                }
                if let Some(code) = exit_code(raw) {
                    self.exits.insert(*pid, code);
                    continue;
                }
                if let Some((rss, _)) = memory(raw) {
                    rss_sum = rss_sum.saturating_add(rss);
                }
            }
            live.push(LiveProc {
                pid: *pid,
                ppid,
                command,
            });
        }
        self.peak_memory = self.peak_memory.max(rss_sum);
        let gone: Vec<u32> = self
            .handles
            .keys()
            .copied()
            .filter(|pid| !pids.contains(pid))
            .collect();
        for pid in gone {
            if let Some(handle) = self.handles.get(&pid) {
                if let Some(code) = exit_code(handle.raw()) {
                    self.exits.insert(pid, code);
                }
                if let Some(ms) = cpu_ms(handle.raw()) {
                    self.cpu_ms.insert(pid, ms);
                }
                if let Some(bytes) = io_bytes(handle.raw()) {
                    self.io_bytes.insert(pid, bytes);
                }
            }
        }
        let (cpu_ms, io_bytes) = match &self.mode {
            Mode::Job(job) => job_totals(job.raw()).unwrap_or_else(|| self.sum_totals()),
            Mode::Tree => self.sum_totals(),
        };
        Ok(Sample {
            live,
            exits: self.exits.clone(),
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
        if until_stable(|| self.threads(true, &mut done))? {
            return Ok("job threads suspended");
        }
        let _ = self.resume();
        Err(io::Error::other("the job kept starting threads"))
    }

    /// Resume: every thread of every process in the job resumed once.
    pub fn resume(&self) -> io::Result<&'static str> {
        self.threads(false, &mut BTreeSet::new())?;
        Ok("job threads resumed")
    }

    /// One pass over the job's threads not in `done`; returns how many it
    /// acted on, each then added to `done`.
    fn threads(&self, suspend: bool, done: &mut BTreeSet<u32>) -> io::Result<usize> {
        let pids: BTreeSet<u32> = match &self.mode {
            Mode::Job(job) => job_pids(job.raw())?.into_iter().collect(),
            Mode::Tree => self.seen.iter().copied().chain([self.root]).collect(),
        };
        let snap = Owned::new(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) })?;
        let mut entry: ThreadEntry32 = unsafe { std::mem::zeroed() };
        entry.size = size_of::<ThreadEntry32>() as u32;
        if unsafe { Thread32First(snap.raw(), &mut entry) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut acted = 0;
        loop {
            if pids.contains(&entry.owner)
                && entry.owner != std::process::id()
                && !done.contains(&entry.thread_id)
            {
                let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.thread_id) };
                if !thread.is_null() {
                    unsafe {
                        if suspend {
                            SuspendThread(thread);
                        } else {
                            ResumeThread(thread);
                        }
                        CloseHandle(thread);
                    }
                    done.insert(entry.thread_id);
                    acted += 1;
                }
            }
            entry.size = size_of::<ThreadEntry32>() as u32;
            if unsafe { Thread32Next(snap.raw(), &mut entry) } == 0 {
                break;
            }
        }
        Ok(acted)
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
                    if err.raw_os_error() == Some(5) {
                        return Ok(());
                    }
                    return Err(err);
                }
                Ok(())
            }
            Mode::Tree => {
                for pid in self.seen.iter().rev() {
                    terminate(*pid);
                }
                terminate(self.root);
                Ok(())
            }
        }
    }

    fn ensure(&mut self, pid: u32) {
        if self.handles.contains_key(&pid) {
            return;
        }
        let access = PROCESS_QUERY_INFORMATION
            | PROCESS_VM_READ
            | PROCESS_QUERY_LIMITED_INFORMATION
            | PROCESS_TERMINATE;
        if let Ok(handle) = Owned::new(unsafe { OpenProcess(access, 0, pid) }) {
            self.handles.insert(pid, handle);
            return;
        }
        if let Ok(handle) =
            Owned::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })
        {
            self.handles.insert(pid, handle);
        }
    }

    fn sum_totals(&self) -> (u64, u64) {
        (
            self.cpu_ms.values().copied().sum(),
            self.io_bytes.values().copied().sum(),
        )
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.stop);
        let _ = self.kill();
    }
}

fn terminate(pid: u32) {
    if pid == 0 || pid == std::process::id() {
        return;
    }
    if let Ok(handle) = Owned::new(unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) }) {
        unsafe { TerminateProcess(handle.raw(), 1) };
    }
}

struct Brief {
    parent: u32,
    exe: String,
}

fn process_briefs() -> io::Result<BTreeMap<u32, Brief>> {
    let snap = Owned::new(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })?;
    let mut entry: ProcessEntry32W = unsafe { std::mem::zeroed() };
    entry.size = size_of::<ProcessEntry32W>() as u32;
    if unsafe { Process32FirstW(snap.raw(), &mut entry) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut out = BTreeMap::new();
    loop {
        let exe = wide_to_string(&entry.exe_file);
        out.insert(
            entry.pid,
            Brief {
                parent: entry.parent,
                exe,
            },
        );
        entry.size = size_of::<ProcessEntry32W>() as u32;
        if unsafe { Process32NextW(snap.raw(), &mut entry) } == 0 {
            break;
        }
    }
    Ok(out)
}

/// The run's process tree from a snapshot's parent links. A process whose
/// recorded parent pid started after it is not that process's child: the
/// pid was reused (its real parent exited earlier), so it is left out. When
/// either start time is unknown the link is kept (strict by default).
fn descendants(
    root: u32,
    briefs: &BTreeMap<u32, Brief>,
    created: impl Fn(u32) -> Option<u64>,
) -> BTreeSet<u32> {
    let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for (pid, brief) in briefs {
        children.entry(brief.parent).or_default().push(*pid);
    }
    let mut out = BTreeSet::new();
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        if out.len() > 10_000 || !out.insert(pid) {
            continue;
        }
        if let Some(kids) = children.get(&pid) {
            let parent = created(pid);
            stack.extend(
                kids.iter()
                    .copied()
                    .filter(|kid| !matches!((parent, created(*kid)), (Some(p), Some(k)) if k < p)),
            );
        }
    }
    out
}

/// A process's creation time (FILETIME ticks), if it can be read.
fn created_at(pid: u32) -> Option<u64> {
    let handle =
        Owned::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) }).ok()?;
    let mut create = Filetime { low: 0, high: 0 };
    let mut exit = Filetime { low: 0, high: 0 };
    let mut kernel = Filetime { low: 0, high: 0 };
    let mut user = Filetime { low: 0, high: 0 };
    if unsafe { GetProcessTimes(handle.raw(), &mut create, &mut exit, &mut kernel, &mut user) } == 0
    {
        return None;
    }
    Some(filetime(create))
}

fn job_pids(job: *mut c_void) -> io::Result<Vec<u32>> {
    let mut cap = 64_usize;
    loop {
        let bytes = 8 + cap * size_of::<usize>();
        let mut buf = vec![0_u8; bytes];
        let ok = unsafe {
            QueryInformationJobObject(
                job,
                JOB_OBJECT_BASIC_PROCESS_ID_LIST,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(234) && cap < 100_000 {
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

fn job_totals(job: *mut c_void) -> Option<(u64, u64)> {
    let mut info: BasicAndIo = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        QueryInformationJobObject(
            job,
            JOB_OBJECT_BASIC_AND_IO,
            (&raw mut info).cast(),
            size_of::<BasicAndIo>() as u32,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        return None;
    }
    let ticks = info.basic.total_user.max(0) as u64 + info.basic.total_kernel.max(0) as u64;
    let cpu_ms = ticks / 10_000;
    let io = info
        .io
        .read_bytes
        .saturating_add(info.io.write_bytes)
        .saturating_add(info.io.other_bytes);
    Some((cpu_ms, io))
}

fn cpu_ms(process: *mut c_void) -> Option<u64> {
    let mut create = Filetime { low: 0, high: 0 };
    let mut exit = Filetime { low: 0, high: 0 };
    let mut kernel = Filetime { low: 0, high: 0 };
    let mut user = Filetime { low: 0, high: 0 };
    if unsafe { GetProcessTimes(process, &mut create, &mut exit, &mut kernel, &mut user) } == 0 {
        return None;
    }
    let ticks = filetime(kernel).saturating_add(filetime(user));
    Some(ticks / 10_000)
}

fn filetime(value: Filetime) -> u64 {
    (u64::from(value.high) << 32) | u64::from(value.low)
}

fn memory(process: *mut c_void) -> Option<(u64, u64)> {
    let mut counters: MemoryCounters = unsafe { std::mem::zeroed() };
    counters.cb = size_of::<MemoryCounters>() as u32;
    if unsafe { K32GetProcessMemoryInfo(process, &mut counters, counters.cb) } == 0 {
        return None;
    }
    Some((
        counters.working_set as u64,
        counters.peak_working_set as u64,
    ))
}

fn io_bytes(process: *mut c_void) -> Option<u64> {
    let mut counters: IoCounters = unsafe { std::mem::zeroed() };
    if unsafe { GetProcessIoCounters(process, &mut counters) } == 0 {
        return None;
    }
    Some(
        counters
            .read_bytes
            .saturating_add(counters.write_bytes)
            .saturating_add(counters.other_bytes),
    )
}

fn exit_code(process: *mut c_void) -> Option<i32> {
    let mut code = 0_u32;
    if unsafe { GetExitCodeProcess(process, &mut code) } == 0 || code == STILL_ACTIVE {
        return None;
    }
    Some(code as i32)
}

fn parent_pid(process: *mut c_void) -> Option<u32> {
    let mut info: ProcessBasicInformation = unsafe { std::mem::zeroed() };
    let mut ret = 0_u32;
    let status = unsafe {
        NtQueryInformationProcess(
            process,
            PROCESS_BASIC_INFORMATION,
            (&raw mut info).cast(),
            size_of::<ProcessBasicInformation>() as u32,
            &mut ret,
        )
    };
    if status != 0 {
        return None;
    }
    Some(info.parent as u32)
}

fn command_line(process: *mut c_void) -> Option<String> {
    let mut needed = 0_u32;
    unsafe {
        NtQueryInformationProcess(
            process,
            PROCESS_COMMAND_LINE,
            ptr::null_mut(),
            0,
            &mut needed,
        );
    }
    if needed == 0 || needed > 1024 * 1024 {
        return command_from_peb(process);
    }
    let mut buf = vec![0_u8; needed as usize + 16];
    let status = unsafe {
        NtQueryInformationProcess(
            process,
            PROCESS_COMMAND_LINE,
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
            &mut needed,
        )
    };
    if status != 0 {
        return command_from_peb(process);
    }
    let text = unsafe {
        let header = &*buf.as_ptr().cast::<UnicodeString>();
        wide_from_buffer(&buf, header)
    };
    if text.is_empty() {
        command_from_peb(process)
    } else {
        Some(super::log::bound_command(&text))
    }
}

fn wide_from_buffer(buf: &[u8], header: &UnicodeString) -> String {
    let len = header.length as usize;
    if len == 0 || !len.is_multiple_of(2) {
        return String::new();
    }
    let base = buf.as_ptr() as usize;
    let end = base + buf.len();
    let ptr = header.buffer as usize;
    let chars = if ptr >= base && ptr.saturating_add(len) <= end {
        header.buffer
    } else {
        buf.as_ptr().wrapping_add(size_of::<UnicodeString>()) as *const u16
    };
    if chars.is_null() {
        return String::new();
    }
    let slice = unsafe { std::slice::from_raw_parts(chars, len / 2) };
    String::from_utf16_lossy(slice)
        .trim_end_matches('\0')
        .to_string()
}

fn command_from_peb(process: *mut c_void) -> Option<String> {
    let mut info: ProcessBasicInformation = unsafe { std::mem::zeroed() };
    let mut ret = 0_u32;
    let status = unsafe {
        NtQueryInformationProcess(
            process,
            PROCESS_BASIC_INFORMATION,
            (&raw mut info).cast(),
            size_of::<ProcessBasicInformation>() as u32,
            &mut ret,
        )
    };
    if status != 0 || info.peb.is_null() {
        return None;
    }
    let mut params = [0_u8; 8];
    if !read_mem(process, unsafe { info.peb.add(0x20) }, &mut params) {
        return None;
    }
    let params = usize::from_le_bytes(params) as *const u8;
    if params.is_null() {
        return None;
    }
    let mut header = [0_u8; 16];
    if !read_mem(process, unsafe { params.add(0x70) }, &mut header) {
        return None;
    }
    let len = u16::from_le_bytes([header[0], header[1]]) as usize;
    let buf = usize::from_le_bytes(header[8..16].try_into().ok()?) as *const u8;
    if len == 0 || len > super::log::MAX_COMMAND_BYTES || buf.is_null() {
        return None;
    }
    let mut raw = vec![0_u8; len];
    if !read_mem(process, buf, &mut raw) {
        return None;
    }
    let wide: Vec<u16> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    Some(super::log::bound_command(
        String::from_utf16_lossy(&wide).trim_end_matches('\0'),
    ))
}

/// A UNICODE_STRING inside the x64 RTL_USER_PROCESS_PARAMETERS at `offset`
/// (0x38 CurrentDirectory.DosPath, 0xB0 WindowTitle). Needs PROCESS_VM_READ;
/// any failed read gives None.
fn peb_parameter(process: *mut c_void, offset: usize) -> Option<String> {
    let mut info: ProcessBasicInformation = unsafe { std::mem::zeroed() };
    let mut ret = 0_u32;
    let status = unsafe {
        NtQueryInformationProcess(
            process,
            PROCESS_BASIC_INFORMATION,
            (&raw mut info).cast(),
            size_of::<ProcessBasicInformation>() as u32,
            &mut ret,
        )
    };
    if status != 0 || info.peb.is_null() {
        return None;
    }
    let mut params = [0_u8; 8];
    if !read_mem(process, unsafe { info.peb.add(0x20) }, &mut params) {
        return None;
    }
    let params = usize::from_le_bytes(params) as *const u8;
    let mut header = [0_u8; 16];
    if params.is_null() || !read_mem(process, unsafe { params.add(offset) }, &mut header) {
        return None;
    }
    let len = u16::from_le_bytes([header[0], header[1]]) as usize;
    let buf = usize::from_le_bytes(header[8..16].try_into().ok()?) as *const u8;
    if len == 0 || !len.is_multiple_of(2) || len > 0xFFFE || buf.is_null() {
        return None;
    }
    let mut raw = vec![0_u8; len];
    if !read_mem(process, buf, &mut raw) {
        return None;
    }
    let wide: Vec<u16> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    Some(
        String::from_utf16_lossy(&wide)
            .trim_end_matches('\0')
            .to_owned(),
    )
}

pub(super) fn current_directory(process: *mut c_void) -> Option<String> {
    peb_parameter(process, 0x38)
}

pub(super) fn window_title(process: *mut c_void) -> Option<String> {
    peb_parameter(process, 0xB0)
}

fn read_mem(process: *mut c_void, addr: *const u8, buf: &mut [u8]) -> bool {
    if addr.is_null() {
        return false;
    }
    let mut got = 0_usize;
    unsafe {
        ReadProcessMemory(process, addr, buf.as_mut_ptr(), buf.len(), &mut got) != 0
            && got == buf.len()
    }
}

fn image_name(process: *mut c_void) -> Option<String> {
    let mut buf = [0_u16; 1024];
    let mut len = buf.len() as u32;
    if unsafe { QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut len) } == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

fn wide_to_string(wide: &[u16]) -> String {
    let end = wide.iter().position(|c| *c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}

static STOP: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn on_ctrl(_: u32) -> i32 {
    STOP.store(true, Ordering::SeqCst);
    1
}

pub struct StopGuard;

impl StopGuard {
    pub fn arm() -> io::Result<Self> {
        STOP.store(false, Ordering::SeqCst);
        let ok = unsafe { SetConsoleCtrlHandler(Some(on_ctrl), 1) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self)
    }
}

impl Drop for StopGuard {
    fn drop(&mut self) {
        unsafe { SetConsoleCtrlHandler(Some(on_ctrl), 0) };
    }
}

pub fn stop_requested() -> bool {
    STOP.load(Ordering::SeqCst)
}

pub fn clear_stop() {
    STOP.store(false, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_reused_parent_pid_does_not_adopt_an_older_process() {
        let brief = |parent: u32, exe: &str| Brief {
            parent,
            exe: exe.into(),
        };
        // 10 is the run; 20 its test shell (pid reused: an Edge started
        // long before it still names 20 as parent); 30 a real child of 20.
        let briefs = BTreeMap::from([
            (10, brief(1, "aider.exe")),
            (20, brief(10, "cmd.exe")),
            (30, brief(20, "rustc.exe")),
            (40, brief(20, "msedge.exe")),
        ]);
        let created = |pid: u32| match pid {
            10 => Some(1000),
            20 => Some(1100),
            30 => Some(1200),
            40 => Some(50),
            _ => None,
        };
        let tree = descendants(10, &briefs, created);
        assert_eq!(tree, BTreeSet::from([10, 20, 30]));
        // A real browser child (started after its parent) stays in the tree.
        let created = |pid: u32| if pid == 40 { Some(1300) } else { created(pid) };
        assert!(descendants(10, &briefs, created).contains(&40));
        // Unknown start times keep the link.
        assert!(descendants(10, &briefs, |_| None).contains(&40));
    }

    use super::*;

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
        let mut info: BasicAndIo = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            QueryInformationJobObject(
                job.raw(),
                JOB_OBJECT_BASIC_AND_IO,
                (&raw mut info).cast(),
                size_of::<BasicAndIo>() as u32,
                ptr::null_mut(),
            )
        };
        assert_ne!(ok, 0, "{}", io::Error::last_os_error());
    }
}

#[cfg(test)]
mod stop_tests {
    use super::*;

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
            assert_eq!(path.parent(), Some(std::env::temp_dir().as_path()));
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

    #[test]
    fn descendants_handle_empty_cycles_and_missing_times() {
        assert_eq!(
            descendants(9, &BTreeMap::new(), |_| None),
            BTreeSet::from([9])
        );
        let brief = |parent| Brief {
            parent,
            exe: String::new(),
        };
        let entries = BTreeMap::from([(1, brief(2)), (2, brief(1)), (3, brief(2)), (4, brief(3))]);
        assert_eq!(
            descendants(1, &entries, |_| None),
            BTreeSet::from([1, 2, 3, 4])
        );
        assert_eq!(
            descendants(1, &entries, |pid| match pid {
                1 => Some(10),
                2 => Some(11),
                3 => Some(9),
                _ => None,
            }),
            BTreeSet::from([1, 2])
        );
    }

    #[test]
    fn wide_strings_handle_terminators_and_invalid_surrogates() {
        assert_eq!(wide_to_string(&[]), "");
        assert_eq!(wide_to_string(&[65, 0, 66]), "A");
        assert_eq!(wide_to_string(&[0xd800, 66]), "\u{fffd}B");
        assert_eq!(
            filetime(Filetime {
                low: u32::MAX,
                high: 7
            }),
            (7_u64 << 32) | u64::from(u32::MAX)
        );
    }
}
