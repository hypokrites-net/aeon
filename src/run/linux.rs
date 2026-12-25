// SPDX-License-Identifier: BSD-3-Clause
//! Linux process tree. A writable cgroup v2 child holds every descendant.
//! Otherwise the command is a new process group. Both paths signal the group
//! and, when a cgroup exists, write `cgroup.kill` after the grace period.
#![allow(unsafe_code)]
use super::acts::{Level, Standing};
use super::condition::{Machine, Proc};
use super::log::bound_command;
use super::{LiveProc, Sample};
use crate::linux::{parse_proc_stat, vm_bytes};
use libc::{ESRCH, SIGCONT, SIGHUP, SIGINT, SIGKILL, SIGPIPE, SIGSTOP, SIGTERM, c_void};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CStr, CString};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub struct Launch {
    cgroup: Option<PathBuf>,
    procs_path: Option<CString>,
}

impl Launch {
    pub fn prepare(run_id: &str) -> io::Result<Self> {
        let cgroup = make_cgroup(run_id);
        let procs_path = cgroup.as_ref().and_then(|dir| {
            CString::new(dir.join("cgroup.procs").into_os_string().into_vec()).ok()
        });
        Ok(Self { cgroup, procs_path })
    }

    pub fn apply(&self, cmd: &mut std::process::Command) {
        let procs_path = self.procs_path.clone();
        unsafe {
            cmd.pre_exec(move || {
                // pre_exec runs between fork and exec. Only the libc calls below run here.
                if libc::setpgid(0, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
                // If this supervisor is killed, the direct child dies with it.
                libc::prctl(libc::PR_SET_PDEATHSIG, SIGKILL);
                if libc::getppid() == 1 {
                    libc::_exit(1);
                }
                if let Some(path) = &procs_path {
                    enter_group(path);
                }
                Ok(())
            });
        }
    }

    pub fn contain(self, child: &Child) -> io::Result<Tree> {
        let root = child.id();
        if let Some(dir) = &self.cgroup {
            let _ = fs::write(dir.join("cgroup.procs"), format!("{root}"));
        }
        let cgroup = self.cgroup.and_then(|dir| verified_cgroup(dir, root));
        let label = if cgroup.is_some() {
            "linux-cgroup"
        } else {
            "linux-pgroup"
        };
        // The root pinned from spawn (a pidfd through liminal-net): a signal
        // to it can never reach a process that reused the number.
        let signals = crate::signals::client().ok();
        let pinned = signals.as_ref().and_then(|s| s.pin(root).ok());
        Ok(Tree {
            signals,
            pinned,
            root,
            pgid: root,
            cgroup,
            label,
            cpu_ticks: BTreeMap::new(),
            io_bytes: BTreeMap::new(),

            peak_memory: 0,
            clk: clock_ticks(),
            last_pids: BTreeSet::new(),
            frozen: None,
        })
    }

    pub fn abort(self) {
        if let Some(dir) = self.cgroup {
            let _ = fs::remove_dir(dir);
        }
    }
}

pub struct Tree {
    signals: Option<crate::signals::Signals>,
    pinned: Option<liminal_net::signals::Pinned>,
    root: u32,
    pgid: u32,
    cgroup: Option<PathBuf>,
    label: &'static str,
    cpu_ticks: BTreeMap<u32, u64>,
    io_bytes: BTreeMap<u32, u64>,

    peak_memory: u64,
    clk: u64,
    last_pids: BTreeSet<u32>,
    // Exact identities survive a parent exiting before CONT.
    frozen: Option<BTreeSet<(u32, u64)>>,
}

impl Tree {
    pub fn label(&self) -> &'static str {
        self.label
    }

    pub fn root(&self) -> u32 {
        self.root
    }

    /// Only a parent hears a child's exit code, and `aeon run` is that of the
    /// first process alone.
    pub fn exits(&mut self) -> BTreeMap<u32, i32> {
        BTreeMap::new()
    }

    pub fn sample(&mut self) -> io::Result<Sample> {
        let pids = self.members()?;
        let mut live = Vec::new();
        let mut rss_sum = 0_u64;
        for pid in &pids {
            let command = cmdline(*pid);
            let stat = stat_of(*pid);
            let (ppid, ticks, _) = stat.unwrap_or((0, 0, 0));
            if ticks > 0 {
                self.cpu_ticks.insert(*pid, ticks);
            }
            if let Some(bytes) = proc_io(*pid) {
                self.io_bytes.insert(*pid, bytes);
            }
            if let Some(rss) = status_bytes(*pid, "VmRSS") {
                rss_sum = rss_sum.saturating_add(rss);
            }
            live.push(LiveProc {
                pid: *pid,
                ppid,
                started: stat.map(|s| s.2),
                command,
            });
        }
        self.peak_memory = self.peak_memory.max(rss_sum);
        if let Some(peak) = self.cgroup.as_ref().and_then(|dir| memory_peak(dir)) {
            self.peak_memory = self.peak_memory.max(peak);
        }
        self.last_pids = pids;
        let cpu_ms = self
            .cgroup
            .as_ref()
            .and_then(|dir| cpu_usage_ms(dir))
            .unwrap_or_else(|| ticks_to_ms(self.cpu_ticks.values().copied().sum(), self.clk));
        let io_bytes = self
            .cgroup
            .as_ref()
            .and_then(|dir| io_usage(dir))
            .unwrap_or_else(|| self.io_bytes.values().copied().sum());
        Ok(Sample {
            live,

            cpu_ms,
            peak_memory: self.peak_memory,
            io_bytes,
        })
    }

    /// TERM to the group, and to each member that left it (setsid).
    pub fn graceful(&self) -> io::Result<()> {
        self.signal_all(SIGTERM)
    }

    /// A signal to the root's group and to every member outside it (a
    /// `setsid` descendant, which a group signal misses). The strays are
    /// found first: once the group has died they hang from no parent of
    /// the tree.
    fn signal_all(&self, sig: i32) -> io::Result<()> {
        let strays: Vec<u32> = self
            .members()
            .map(|members| {
                members
                    .into_iter()
                    .filter(|pid| *pid != self.root && stat_pgrp(*pid) != Some(self.pgid))
                    .collect()
            })
            .unwrap_or_default();
        let sent = signal_group(self.pgid, sig);
        for pid in strays {
            signal_one(pid, sig);
        }
        sent
    }

    pub fn kill(&self) -> io::Result<()> {
        if let Some(dir) = &self.cgroup {
            let _ = fs::write(dir.join("cgroup.kill"), b"1");
        }
        let _ = signal_group(self.pgid, SIGKILL);
        for pid in &self.last_pids {
            if *pid != self.root {
                signal_one(*pid, SIGKILL);
            }
        }
        match (&self.signals, &self.pinned) {
            (Some(signals), Some(pinned)) => {
                let _ = signals.send_pinned(
                    pinned,
                    crate::signals::Signal::KILL,
                    &liminal_net::signals::SendOptions::default(),
                );
            }
            _ => signal_one(self.root, SIGKILL),
        }
        Ok(())
    }

    fn members(&self) -> io::Result<BTreeSet<u32>> {
        let mut set = BTreeSet::new();
        if let Some(dir) = &self.cgroup
            && let Ok(text) = fs::read_to_string(dir.join("cgroup.procs"))
        {
            set.extend(
                text.lines()
                    .filter_map(|line| line.trim().parse::<u32>().ok()),
            );
        }
        let mut parents = BTreeMap::new();
        let mut groups = BTreeMap::new();
        let entries = fs::read_dir("/proc")?;
        for entry in entries.flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            let Ok(text) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
                continue;
            };
            let Some(stat) = parse_proc_stat(pid, &text) else {
                continue;
            };
            parents.insert(pid, stat.parent);
            groups.insert(pid, stat.pgrp);
        }
        for (pid, pgrp) in &groups {
            if *pgrp == self.pgid || is_descendant(*pid, self.root, &parents) {
                set.insert(*pid);
            }
        }
        set.remove(&std::process::id());
        Ok(set)
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = self.kill();
        if let Some(dir) = &self.cgroup {
            let _ = fs::remove_dir(dir);
        }
    }
}

fn is_descendant(mut pid: u32, root: u32, parents: &BTreeMap<u32, u32>) -> bool {
    for _ in 0..64 {
        if pid == root {
            return true;
        }
        let Some(&parent) = parents.get(&pid) else {
            return false;
        };
        if parent == 0 || parent == pid {
            return false;
        }
        pid = parent;
    }
    false
}

fn stat_pgrp(pid: u32) -> Option<u32> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_proc_stat(pid, &text).map(|stat| stat.pgrp)
}

/// Parent, processor ticks and start ticks.
fn stat_of(pid: u32) -> Option<(u32, u64, u64)> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let stat = parse_proc_stat(pid, &text)?;
    let ticks = stat.user_ticks.unwrap_or(0) + stat.system_ticks.unwrap_or(0);
    Some((stat.parent, ticks, stat.start_ticks))
}

/// When a process started, in clock ticks since the machine did.
pub(crate) fn started(pid: u32) -> Option<u64> {
    stat_of(pid).map(|s| s.2)
}

// Linux has an exact boot identifier.
pub(super) fn boot_ms() -> u64 {
    0
}

/// Tells one start of the machine from another: start ticks begin anew.
pub(crate) fn boot_id() -> String {
    let id = fs::read_to_string("/proc/sys/kernel/random/boot_id");
    id.unwrap_or_default().trim().to_owned()
}

/// The processes of this machine now, without those that ended and wait
/// for their parent to notice.
pub(crate) fn machine() -> io::Result<Machine> {
    let stat = fs::read_to_string("/proc/stat")?;
    let boot = stat.lines().find_map(|l| l.strip_prefix("btime "));
    let boot = boot.and_then(|s| s.trim().parse::<u64>().ok());
    let boot = boot.ok_or_else(|| io::Error::other("no start time of the machine"))? * 1000;
    let hz = clock_ticks();
    let mut procs = BTreeMap::new();
    for entry in fs::read_dir("/proc")?.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let text = fs::read_to_string(format!("/proc/{pid}/stat"));
        let Some((proc, wrapper)) = text.ok().and_then(|t| listed(pid, &t, boot, hz)) else {
            continue;
        };
        let bytes = status_bytes(pid, "VmRSS").unwrap_or(0);
        let wrapper = wrapper && {
            let raw = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            let text = String::from_utf8_lossy(&raw).into_owned();
            let mut args = text.trim_end_matches('\0').split('\0').map(str::to_owned);
            let image = args.next().unwrap_or_default();
            crate::recognition::is_aeon_run(&image, &args.collect::<Vec<_>>())
        };
        procs.insert(
            pid,
            Proc {
                bytes,
                wrapper,
                ..proc
            },
        );
    }
    Ok(Machine {
        now: super::condition::clock(),
        boot,
        id: boot_id(),
        own: std::process::id(),
        procs,
    })
}

/// One process from its stat line, and whether it is an Aeon; None for one
/// that has ended.
fn listed(pid: u32, text: &str, boot: u64, hz: u64) -> Option<(Proc, bool)> {
    let stat = parse_proc_stat(pid, text)?;
    let (head, rest) = text.rsplit_once(')')?;
    let state = rest.trim_start().chars().next();
    if matches!(state, Some('Z' | 'X' | 'x')) {
        return None;
    }
    let name = head.split_once(" (")?.1.to_owned();
    let aeon = name == "aeon";
    let proc = Proc {
        parent: stat.parent,
        start: stat.start_ticks,
        began: boot + ticks_to_ms(stat.start_ticks, hz),
        name,
        bytes: 0,
        wrapper: false,
        stopped: state == Some('T'),
    };
    Some((proc, aeon))
}

/// Asks (TERM) or makes (KILL) the process with this number and start end,
/// and no other: the pidfd is taken first and the start compared after, so
/// the number cannot come to mean another process in between. False when
/// that process is gone.
pub(crate) fn end_process(pid: u32, start: u64, force: bool) -> io::Result<bool> {
    if pid < 2 || pid == std::process::id() {
        return Err(io::Error::other("Aeon does not end itself"));
    }
    send_to(pid, start, if force { SIGKILL } else { SIGTERM })
}

/// A signal to the process with this number and start, and no other.
fn send_to(pid: u32, start: u64, sig: i32) -> io::Result<bool> {
    let gone = |e: io::Error| match e.raw_os_error() {
        Some(ESRCH) => Ok(false),
        _ => Err(e),
    };
    // SAFETY: plain system calls; the descriptor is closed below.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as i32, 0) } as i32;
    if fd < 0 {
        return gone(io::Error::last_os_error());
    }
    let sent = if started(pid) != Some(start) {
        Ok(false)
    } else {
        let none = std::ptr::null::<c_void>();
        let rc = unsafe { libc::syscall(libc::SYS_pidfd_send_signal, fd, sig, none, 0) };
        match rc {
            0 => Ok(true),
            _ => gone(io::Error::last_os_error()),
        }
    };
    unsafe { libc::close(fd) };
    sent
}

fn cmdline(pid: u32) -> String {
    let raw = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let parts: Vec<String> = raw
        .split(|b| *b == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect();
    let joined = if parts.is_empty() {
        fs::read_to_string(format!("/proc/{pid}/comm"))
            .unwrap_or_default()
            .trim()
            .to_string()
    } else {
        parts.join(" ")
    };
    bound_command(&joined)
}

fn status_bytes(pid: u32, key: &str) -> Option<u64> {
    let text = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    vm_bytes(&text, key)
}

fn proc_io(pid: u32) -> Option<u64> {
    let text = fs::read_to_string(format!("/proc/{pid}/io")).ok()?;
    Some(proc_io_bytes(&text))
}

fn proc_io_bytes(text: &str) -> u64 {
    let mut read_bytes = 0_u64;
    let mut write_bytes = 0_u64;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("read_bytes:") {
            read_bytes = rest.trim().parse().unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("write_bytes:") {
            write_bytes = rest.trim().parse().unwrap_or(0);
        }
    }
    read_bytes.saturating_add(write_bytes)
}

fn memory_peak(dir: &Path) -> Option<u64> {
    fs::read_to_string(dir.join("memory.peak"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

fn cpu_usage_ms(dir: &Path) -> Option<u64> {
    let text = fs::read_to_string(dir.join("cpu.stat")).ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("usage_usec") {
            let usec: u64 = rest.trim().parse().ok()?;
            return Some(usec / 1000);
        }
    }
    None
}

fn io_usage(dir: &Path) -> Option<u64> {
    let text = fs::read_to_string(dir.join("io.stat")).ok()?;
    let mut total = 0_u64;
    let mut any = false;
    for line in text.lines() {
        for token in line.split_whitespace() {
            if let Some(rest) = token
                .strip_prefix("rbytes=")
                .or_else(|| token.strip_prefix("wbytes="))
                && let Ok(n) = rest.parse::<u64>()
            {
                total = total.saturating_add(n);
                any = true;
            }
        }
    }
    any.then_some(total)
}

fn ticks_to_ms(ticks: u64, clk: u64) -> u64 {
    ticks.saturating_mul(1000).checked_div(clk).unwrap_or(0)
}

pub(crate) fn clock_ticks() -> u64 {
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if hz <= 0 { 100 } else { hz as u64 }
}

/// The size of a page of memory.
pub(crate) fn page_bytes() -> u64 {
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if size <= 0 { 4096 } else { size as u64 }
}

fn signal_group(pgid: u32, sig: i32) -> io::Result<()> {
    if pgid == 0 || pgid == std::process::id() {
        return Ok(());
    }
    let rc = unsafe { libc::kill(-(pgid as i32), sig) };
    if rc != 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(ESRCH) {
            return Ok(());
        }
        return Err(err);
    }
    Ok(())
}

fn signal_one(pid: u32, sig: i32) {
    if pid == 0 || pid == std::process::id() {
        return;
    }
    unsafe { libc::kill(pid as i32, sig) };
}

fn verified_cgroup(dir: PathBuf, pid: u32) -> Option<PathBuf> {
    let pid = pid.to_string();
    if let Ok(text) = fs::read_to_string(dir.join("cgroup.procs"))
        && text.lines().any(|line| line.trim() == pid)
    {
        return Some(dir);
    }
    let _ = fs::remove_dir(dir);
    None
}

fn make_cgroup(run_id: &str) -> Option<PathBuf> {
    let own = own_cgroup_dir()?;
    let name = cgroup_name(run_id);
    let mut candidates = vec![own.join(&name)];
    if let Some(parent) = own.parent() {
        candidates.push(parent.join(&name));
    }
    for dir in candidates {
        if fs::create_dir(&dir).is_ok() {
            if dir.join("cgroup.procs").exists() {
                return Some(dir);
            }
            let _ = fs::remove_dir(&dir);
        }
    }
    None
}

fn own_cgroup_dir() -> Option<PathBuf> {
    let text = fs::read_to_string("/proc/self/cgroup").ok()?;
    let line = text.lines().find(|line| line.starts_with("0::"))?;
    let rel = line.strip_prefix("0::")?;
    let root = PathBuf::from("/sys/fs/cgroup");
    if !root.join("cgroup.controllers").exists() {
        return None;
    }
    if rel == "/" {
        Some(root)
    } else {
        Some(root.join(rel.trim_start_matches('/')))
    }
}

/// The processes held together with this one: those of the cgroup that an
/// `aeon run` made for its command, and the first of its process group, which
/// is all there is where no cgroup can be made.
pub(crate) fn mates() -> Vec<u32> {
    let own = own_cgroup_dir().filter(|dir| {
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        name.starts_with("aeon-")
    });
    let listed = own.and_then(|dir| fs::read_to_string(dir.join("cgroup.procs")).ok());
    let listed = listed.unwrap_or_default();
    let listed = listed.lines().filter_map(|l| l.trim().parse().ok());
    listed.chain(stat_pgrp(std::process::id())).collect()
}

fn cgroup_name(run_id: &str) -> String {
    let mut name = String::from("aeon-");
    for ch in run_id.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            name.push(ch);
        } else {
            name.push('_');
        }
        if name.len() >= 48 {
            break;
        }
    }
    name.push('-');
    name.push_str(&std::process::id().to_string());
    name
}

/// Put the calling process into the group of this `cgroup.procs`, where 0
/// means the one that writes. `open`, `write` and `close` only: they allocate
/// nothing between fork and exec.
fn enter_group(procs: &CStr) {
    unsafe {
        let fd = libc::open(procs.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
        if fd >= 0 {
            libc::write(fd, c"0".as_ptr().cast(), 1);
            libc::close(fd);
        }
    }
}

static STOP: AtomicBool = AtomicBool::new(false);

/// The signals `aeon run` catches for its control table, each kept
/// in arrival order with its sender. HUP, INT and TERM also set the stop
/// flag. KILL and STOP cannot be caught; ILL, TRAP, ABRT, BUS, FPE, SEGV and
/// SYS keep their default, since a handler that returns from a real fault
/// faults again. CHLD, PIPE, TTIN and TTOU are the wrapper's own: never
/// caught, and PIPE is ignored as Rust starts it.
pub(crate) const CAUGHT: [i32; 17] = [
    1, 2, 3, 10, 12, 14, 15, 18, 20, 23, 24, 25, 26, 27, 28, 29, 30,
];

/// Received signals, in arrival order: none is merged with another or sorted by
/// its number. A slot holds `1 << 63 | pid << 8 | signal`; 0 is empty. The
/// handler only does atomic stores (async-signal-safe).
const RING: usize = 256;
static SLOTS: [AtomicU64; RING] = [const { AtomicU64::new(0) }; RING];
static HEAD: AtomicU64 = AtomicU64::new(0);
static TAIL: AtomicU64 = AtomicU64::new(0);
static DROPPED: AtomicU64 = AtomicU64::new(0);

fn push(sig: i32, pid: u32) {
    if !(1..64).contains(&sig) {
        return;
    }
    let at = HEAD.fetch_add(1, Ordering::SeqCst);
    if at.wrapping_sub(TAIL.load(Ordering::SeqCst)) >= RING as u64 {
        HEAD.fetch_sub(1, Ordering::SeqCst);
        DROPPED.fetch_add(1, Ordering::SeqCst);
        return;
    }
    let value = 1 << 63 | u64::from(pid) << 8 | sig as u64;
    SLOTS[(at % RING as u64) as usize].store(value, Ordering::SeqCst);
}

unsafe extern "C" fn on_signal(sig: i32, info: *mut libc::siginfo_t, _: *mut c_void) {
    // SAFETY: the kernel passes a valid siginfo with SA_SIGINFO.
    let pid = if info.is_null() {
        0
    } else {
        unsafe { (*info).si_pid() }.max(0) as u32
    };
    if matches!(sig, SIGHUP | SIGINT | SIGTERM) {
        STOP.store(true, Ordering::SeqCst);
    }
    push(sig, pid);
}

/// The signals received since the last call, in the order they came, each
/// with its sender's pid when the kernel gave one.
pub fn take_received() -> Vec<(crate::signals::Signal, Option<u32>)> {
    let mut out = Vec::new();
    let head = HEAD.load(Ordering::SeqCst);
    let mut tail = TAIL.load(Ordering::SeqCst);
    while tail < head {
        let slot = &SLOTS[(tail % RING as u64) as usize];
        let value = slot.swap(0, Ordering::SeqCst);
        if value == 0 {
            // Claimed but not yet written: the next pass takes it.
            break;
        }
        let sig = (value & 0xff) as i32;
        let pid = ((value >> 8) & 0xffff_ffff) as u32;
        if let Some(s) = crate::signals::Signal::from_number(sig) {
            out.push((s, (pid != 0).then_some(pid)));
        }
        tail += 1;
    }
    TAIL.store(tail, Ordering::SeqCst);
    out
}

impl Tree {
    /// Pause: the cgroup freezer when the tree has a cgroup, else SIGSTOP
    /// to its process group.
    pub fn pause(&mut self) -> io::Result<&'static str> {
        if let Some(dir) = &self.cgroup
            && fs::write(dir.join("cgroup.freeze"), b"1").is_ok()
        {
            return Ok("cgroup.freeze");
        }
        let mut held = BTreeSet::new();
        // A setsid child can fork during the first walk. Once the group
        // and all strays are stopped, a further pass must find none new.
        let result = self.stop_members(&mut held);
        self.frozen = Some(held);
        if result.is_err() {
            let _ = self.resume();
        }
        result
    }

    fn stop_members(&self, held: &mut BTreeSet<(u32, u64)>) -> io::Result<&'static str> {
        signal_group(self.pgid, SIGSTOP)?;
        for _ in 0..64 {
            let mut new = false;
            for pid in self.members()? {
                if let Some(start) = started(pid)
                    && held.insert((pid, start))
                {
                    send_to(pid, start, SIGSTOP)?;
                    new = true;
                }
            }
            if !new {
                return Ok("SIGSTOP to the group and descendants");
            }
        }
        Err(io::Error::other("the run kept starting processes"))
    }

    /// Resume, by the same means.
    pub fn resume(&mut self) -> io::Result<&'static str> {
        if self.frozen.is_none()
            && let Some(dir) = &self.cgroup
        {
            fs::write(dir.join("cgroup.freeze"), b"0")?;
            return Ok("cgroup.freeze");
        }
        if let Some(held) = &self.frozen {
            for &(pid, start) in held {
                send_to(pid, start, SIGCONT)?;
            }
        }
        signal_group(self.pgid, SIGCONT)?;
        self.frozen = None;
        Ok("SIGCONT to the group")
    }
}

pub struct StopGuard {
    previous: Vec<(i32, libc::sigaction)>,
}

fn set_action(sig: i32, handler: usize, flags: i32) -> io::Result<libc::sigaction> {
    // SAFETY: a zeroed sigaction is valid; sigemptyset fills its mask.
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = handler;
    action.sa_flags = flags;
    let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
    unsafe { libc::sigemptyset(&mut action.sa_mask) };
    if unsafe { libc::sigaction(sig, &action, &mut old) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(old)
}

impl StopGuard {
    pub fn arm() -> io::Result<Self> {
        STOP.store(false, Ordering::SeqCst);
        let _ = take_received();
        let handler = on_signal as *const () as usize;
        let mut guard = Self {
            previous: Vec::new(),
        };
        // SA_RESTART: interrupted writes resume; SA_SIGINFO: the sender.
        for &sig in &CAUGHT {
            let old = set_action(sig, handler, libc::SA_SIGINFO | libc::SA_RESTART)?;
            guard.previous.push((sig, old));
        }
        let old = set_action(SIGPIPE, libc::SIG_IGN, 0)?;
        guard.previous.push((SIGPIPE, old));
        Ok(guard)
    }
}

impl Drop for StopGuard {
    fn drop(&mut self) {
        for (sig, old) in self.previous.iter().rev() {
            unsafe { libc::sigaction(*sig, old, std::ptr::null_mut()) };
        }
    }
}

pub fn stop_requested() -> bool {
    STOP.load(Ordering::SeqCst)
}

/// Here a closed terminal is a HUP, which leaves Aeon its time.
pub(super) fn closing() -> bool {
    false
}

/// Stops (`on`) or continues each of these processes; one that is gone is
/// left out.
pub(crate) fn hold(procs: &[(u32, u64)], on: bool) -> io::Result<()> {
    let sig = if on { SIGSTOP } else { SIGCONT };
    for &(pid, start) in procs {
        if pid < 2 || pid == std::process::id() {
            return Err(io::Error::other("Aeon does not stop itself"));
        }
        send_to(pid, start, sig)?;
    }
    Ok(())
}

/// Asks the kernel to take the memory of these processes out of RAM: all that
/// the group Aeon made for their run holds is asked back (`memory.reclaim`),
/// and goes to swap or is read from its file again later. How it was done.
/// Without such a group Linux lets nobody do this to another process.
pub(crate) fn trim(procs: &[(u32, u64)]) -> io::Result<&'static str> {
    let exact = |&(pid, start): &(u32, u64)| started(pid) == Some(start);
    let groups = procs.iter().filter(|p| exact(p));
    let groups: std::collections::BTreeSet<_> = groups.filter_map(|p| run_group(p.0)).collect();
    if groups.is_empty() {
        return Err(io::Error::other(
            "its processes are in no cgroup that Aeon made for the run, and without one Linux moves no memory of another process out of RAM",
        ));
    }
    for group in groups {
        let held = fs::read_to_string(group.join("memory.current"));
        let held = held.ok().and_then(|t| t.trim().parse::<u64>().ok());
        let asked = fs::write(
            group.join("memory.reclaim"),
            held.unwrap_or(u64::MAX).to_string(),
        );
        match asked {
            Ok(()) => {}
            // The kernel took what it could.
            Err(e) if e.raw_os_error() == Some(libc::EAGAIN) => {}
            Err(e) => {
                let why = format!("memory.reclaim of its cgroup: {e}");
                return Err(io::Error::new(e.kind(), why));
            }
        }
    }
    Ok("the memory of its cgroup was asked back (memory.reclaim)")
}

/// The group a process is in, while Aeon made that one for a run.
fn run_group(pid: u32) -> Option<PathBuf> {
    let text = fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    let path = text.lines().find_map(|l| l.strip_prefix("0::"))?;
    let name = path.rsplit('/').next()?;
    let number = name.strip_prefix("aeon-")?.rsplit_once('-')?.1;
    number.parse::<u32>().ok()?;
    let dir = Path::new("/sys/fs/cgroup").join(path.trim_start_matches('/'));
    dir.is_dir().then_some(dir)
}

fn nice_of(pid: u32) -> Option<i32> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // After the name: state, then nice as the 17th.
    let mut fields = text.rsplit_once(')')?.1.split_ascii_whitespace();
    fields.nth(16)?.parse().ok()
}

fn oom_of(pid: u32) -> Option<i32> {
    let text = fs::read_to_string(format!("/proc/{pid}/oom_score_adj")).ok()?;
    text.trim().parse().ok()
}

/// Whether the processes are frozen, and their priority.
pub(crate) fn standing(pids: &[u32]) -> BTreeMap<u32, Standing> {
    let one = |pid: u32| {
        let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let state = text.rsplit_once(')')?.1.trim_start().chars().next()?;
        let group = run_group(pid);
        let read = |name: &str| fs::read_to_string(group.as_ref()?.join(name)).ok();
        let held = read("cgroup.events").is_some_and(|t| t.lines().any(|l| l == "frozen 1"));
        let weight = read("cpu.weight").and_then(|t| t.trim().parse::<u32>().ok());
        let level = match (weight, nice_of(pid)?) {
            (Some(101..), _) | (_, ..=-1) => Level::High,
            (Some(..=9), _) | (_, 15..) => Level::Idle,
            (Some(..=99), _) | (_, 1..) => Level::Low,
            _ => Level::Normal,
        };
        Some(Standing {
            frozen: state == 'T' || held,
            level,
            slow: false,
            one_way: weight.is_none() && !may_raise_to(nice_of(pid)?),
        })
    };
    pids.iter().filter_map(|&p| Some((p, one(p)?))).collect()
}

/// Caps the group Aeon made for the run at a share of all processors, or
/// lifts that. Another task is in a group that is not only its own.
pub(crate) fn cap(
    _key: (u32, u64),
    procs: &[(u32, u64)],
    percent: Option<u8>,
) -> io::Result<Vec<String>> {
    let group = procs.first().and_then(|p| run_group(p.0));
    let file = group.map(|dir| dir.join("cpu.max")).filter(|f| f.exists());
    let Some(file) = file else {
        return match percent {
            Some(_) => Err(io::Error::other(
                "it has no control group of its own with a processor limit",
            )),
            None => Ok(Vec::new()),
        };
    };
    let text = fs::read_to_string("/proc/cpuinfo")?;
    let cpus = text.lines().filter(|l| l.starts_with("processor")).count();
    fs::write(file, quota(percent, cpus.max(1)))?;
    Ok(Vec::new())
}

/// The text of `cpu.max`: microseconds of processor time in each 100 ms.
fn quota(percent: Option<u8>, cpus: usize) -> String {
    match percent {
        Some(p) => format!("{} 100000", usize::from(p) * cpus * 1000),
        None => "max 100000".into(),
    }
}

/// Whether this Aeon may set `nice` back to this value.
fn may_raise_to(nice: i32) -> bool {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` is valid for the call.
    let read = unsafe { libc::getrlimit(libc::RLIMIT_NICE, &mut limit) } == 0;
    let root = unsafe { libc::geteuid() } == 0;
    root || read && limit.rlim_cur as i64 >= i64::from(20 - nice)
}

/// Sets processor and memory priority of a tree, its root first, and says
/// what could not be set. In a group Aeon made the group's weight counts;
/// elsewhere each thread's `nice`. "Normal" is what the parent of the tree has.
pub(crate) fn rank(procs: &[(u32, u64)], level: Level) -> io::Result<Vec<String>> {
    let Some(&(root, _)) = procs.first() else {
        return Ok(Vec::new());
    };
    let above = stat_of(root).map_or(0, |s| s.0);
    let base = match above {
        0 | 1 => (0, 0),
        p => (nice_of(p).unwrap_or(0), oom_of(p).unwrap_or(0)),
    };
    let (nice, oom, weight) = match level {
        Level::High => ((base.0 - 5).max(-20), (base.1 - 200).max(-1000), "400"),
        Level::Normal => (base.0, base.1, "100"),
        Level::Low => ((base.0 + 10).min(19), (base.1 + 200).min(1000), "25"),
        Level::Idle => (19, (base.1 + 500).min(1000), "1"),
    };
    let group = run_group(root);
    let write = |name: &str, value: &str| {
        let dir = group.as_ref()?;
        fs::write(dir.join(name), value).ok()
    };
    let weighed = write("cpu.weight", weight).is_some();
    // High keeps what the run holds now; the others keep nothing back.
    let kept = match level {
        Level::High => group
            .as_ref()
            .and_then(|dir| fs::read_to_string(dir.join("memory.current")).ok()),
        _ => Some("0".into()),
    };
    let kept = kept.and_then(|n| write("memory.low", n.trim())).is_some();
    let (mut slow, mut poor) = (None, None);
    for &(pid, start) in procs {
        if pid < 2 || started(pid) != Some(start) {
            continue;
        }
        if !weighed {
            // `nice` belongs to a thread; new ones take it from theirs.
            let tasks = fs::read_dir(format!("/proc/{pid}/task"))
                .into_iter()
                .flatten();
            for task in tasks.flatten() {
                let Ok(id) = task.file_name().to_string_lossy().parse::<u32>() else {
                    continue;
                };
                // SAFETY: plain system call.
                if unsafe { libc::setpriority(libc::PRIO_PROCESS, id, nice) } != 0 {
                    let e = io::Error::last_os_error();
                    slow = slow.or((e.raw_os_error() != Some(ESRCH)).then_some(e));
                }
            }
        }
        if oom_of(pid) != Some(oom)
            && let Err(e) = fs::write(format!("/proc/{pid}/oom_score_adj"), oom.to_string())
        {
            let gone = e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(ESRCH);
            poor = poor.or((!gone).then_some(e));
        }
    }
    // The group's share is what High means there.
    if kept && level == Level::High {
        poor = None;
    }
    if slow.is_some() && poor.is_some() {
        return Err(io::Error::other(
            "this needs rights Aeon does not have (CAP_SYS_NICE, CAP_SYS_RESOURCE)",
        ));
    }
    let mut notes = Vec::new();
    if slow.is_some() {
        notes.push("processor not set, raising it needs CAP_SYS_NICE".to_owned());
    } else if !weighed && matches!(level, Level::Low | Level::Idle) && !may_raise_to(base.0) {
        notes.push("setting the processor back will need CAP_SYS_NICE".to_owned());
    }
    if poor.is_some() {
        notes.push("memory not set, that needs CAP_SYS_RESOURCE".to_owned());
    }
    Ok(notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_io_counts_only_storage_bytes_and_saturates() {
        assert_eq!(
            proc_io_bytes("read_bytes: 4294967296\nwrite_bytes: 7\ncancelled_write_bytes: 3"),
            4294967303
        );
        assert_eq!(proc_io_bytes("read_bytes: bad\nwrite_bytes: 8"), 8);
        assert_eq!(
            proc_io_bytes("write_bytes: 18446744073709551615\nread_bytes: 1"),
            u64::MAX
        );
    }

    #[test]
    fn the_process_list_has_this_process_as_the_other_calls_see_it() {
        let own = std::process::id();
        let m = machine().unwrap();
        let p = &m.procs[&own];
        assert_eq!(Some(p.start), started(own));
        assert!(p.bytes > 1 << 20 && !p.wrapper);
        assert!(!m.id.is_empty() && m.id == boot_id());
        assert!(
            m.boot < p.began && p.began <= m.now + 3000,
            "{} {}",
            m.boot,
            p.began
        );
    }

    #[test]
    fn a_process_that_only_waits_to_be_reaped_is_not_listed() {
        let line =
            |state: &str| format!("7 (a) b) {state} 3 7 7 0 -1 0 0 0 0 0 1 2 0 0 20 0 1 0 250 0 0");
        let (p, aeon) = listed(7, &line("S"), 5000, 100).unwrap();
        assert_eq!((p.name.as_str(), p.parent, p.start), ("a) b", 3, 250));
        assert_eq!((p.began, aeon), (7500, false));
        assert!(listed(7, &line("Z"), 5000, 100).is_none());
        // Stopped is frozen; stopped by a debugger is not.
        let stopped = |state| listed(7, &line(state), 5000, 100).unwrap().0.stopped;
        assert!(stopped("T") && !stopped("t") && !stopped("S"));
    }

    #[test]
    fn a_cap_is_a_share_of_every_processor() {
        assert_eq!(quota(Some(25), 16), "400000 100000");
        assert_eq!(quota(Some(5), 1), "5000 100000");
        assert_eq!(quota(None, 16), "max 100000");
    }

    #[test]
    fn this_process_runs_with_its_own_nice() {
        let own = std::process::id();
        let is = standing(&[own, u32::MAX]);
        assert_eq!(is.len(), 1);
        assert!(!is[&own].frozen);
        // SAFETY: a read of this process's own value.
        let nice = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
        assert_eq!(nice_of(own), Some(nice));
        assert!(hold(&[(own, 0)], true).is_err());
    }

    /// The start is wrong, so nothing is sent: signalling would end this test.
    #[test]
    fn another_start_is_another_process() {
        let parent = stat_of(std::process::id()).unwrap().0;
        if parent > 1 {
            let start = started(parent).unwrap();
            assert!(!end_process(parent, start + 1, false).unwrap());
        }
        assert!(end_process(std::process::id(), 1, true).is_err());
    }

    #[test]
    fn ticks_handle_zero_frequency_and_fractional_seconds() {
        assert_eq!(ticks_to_ms(3, 0), 0);
        assert_eq!(ticks_to_ms(3, 100), 30);
    }

    #[test]
    fn pid_write_and_cgroup_verification() -> io::Result<()> {
        let pid = std::process::id();
        let dir = crate::scratch::test_dir("cgroup");
        let procs = dir.join("cgroup.procs");
        fs::File::create_new(&procs)?;
        enter_group(&CString::new(procs.to_str().unwrap()).unwrap());
        assert_eq!(fs::read_to_string(&procs)?, "0");
        fs::write(&procs, format!("{pid}\n"))?;
        assert_eq!(verified_cgroup(dir.clone(), pid).as_ref(), Some(&*dir));
        assert_eq!(verified_cgroup(dir.clone(), 0), None);
        fs::write(
            dir.join("io.stat"),
            "8:0 rbytes=7 wbytes=12 rios=4\n8:1 rbytes=2",
        )?;
        assert_eq!(io_usage(&dir), Some(21));
        fs::remove_file(dir.join("io.stat"))?;
        fs::remove_file(procs)?;
        assert_eq!(verified_cgroup(dir.clone(), pid), None);
        assert!(!dir.try_exists()?);
        Ok(())
    }

    #[test]
    fn this_program_is_held_with_the_first_of_its_process_group() {
        let stat = fs::read_to_string("/proc/self/stat").unwrap();
        let rest = stat.rsplit_once(')').unwrap().1;
        let group: u32 = rest.split_whitespace().nth(2).unwrap().parse().unwrap();
        assert!(mates().contains(&group));
    }

    #[test]
    fn the_wrapper_catches_its_control_signals_only() {
        // CHLD, PIPE, TTIN and TTOU are never caught; faults keep their
        // default; every other catchable signal is caught for the table.
        for name in crate::signals::testing::POSIX {
            let s = crate::signals::by_name(name).unwrap();
            let fault = matches!(
                name,
                "ILL" | "TRAP" | "ABRT" | "BUS" | "FPE" | "SEGV" | "SYS"
            );
            // KILL and STOP cannot be caught.
            let other = matches!(name, "KILL" | "STOP" | "CHLD" | "PIPE" | "TTIN" | "TTOU");
            let expected = !fault && !other;
            assert_eq!(CAUGHT.contains(&s.number()), expected, "{name}");
        }
    }

    #[test]
    fn received_signals_keep_order_repeats_and_sender() {
        // TSTP then CONT stays in that order; USR1 twice is twice.
        let _ = take_received();
        let names = ["CONT", "USR1", "TSTP", "USR1", "CONT", "TSTP"];
        for (i, name) in names.iter().enumerate() {
            push(
                crate::signals::by_name(name).unwrap().number(),
                100 + i as u32,
            );
        }
        let got = take_received();
        let want: Vec<_> = names
            .iter()
            .enumerate()
            .map(|(i, n)| (crate::signals::by_name(n).unwrap(), Some(100 + i as u32)))
            .collect();
        assert_eq!(got, want);
        assert!(take_received().is_empty());
    }
}
