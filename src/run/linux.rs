// SPDX-License-Identifier: BSD-3-Clause
//! Linux process tree. A writable cgroup v2 child holds every descendant.
//! Otherwise the command is a new process group. Both paths signal the group
//! and, when a cgroup exists, write `cgroup.kill` after the grace period.
#![allow(unsafe_code)]
use super::log::bound_command;
use super::{LiveProc, Sample};
use crate::linux::{parse_proc_stat, vm_bytes};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, c_char, c_void};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const O_WRONLY: i32 = 1;
const O_CLOEXEC: i32 = 0x80000;
const SIGTERM: i32 = 15;
const SIGKILL: i32 = 9;
const SIGINT: i32 = 2;
const ESRCH: i32 = 3;
const PR_SET_PDEATHSIG: i32 = 1;
const _SC_CLK_TCK: i32 = 2;

unsafe extern "C" {
    fn setpgid(pid: i32, pgid: i32) -> i32;
    fn getpid() -> i32;
    fn getppid() -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
    fn prctl(option: i32, arg2: usize, arg3: usize, arg4: usize, arg5: usize) -> i32;
    fn _exit(code: i32) -> !;
    fn open(path: *const c_char, flags: i32, ...) -> i32;
    fn write(fd: i32, buf: *const c_void, count: usize) -> isize;
    fn close(fd: i32) -> i32;
    fn sysconf(name: i32) -> i64;
}

pub struct Launch {
    cgroup: Option<PathBuf>,
    procs_path: Option<Vec<u8>>,
}

impl Launch {
    pub fn prepare(run_id: &str) -> io::Result<Self> {
        let cgroup = make_cgroup(run_id);
        let procs_path = cgroup.as_ref().map(|dir| c_path(&dir.join("cgroup.procs")));
        Ok(Self { cgroup, procs_path })
    }

    pub fn apply(&self, cmd: &mut std::process::Command) {
        let procs_path = self.procs_path.clone();
        unsafe {
            cmd.pre_exec(move || {
                // pre_exec runs between fork and exec. Only the libc calls below run here.
                if setpgid(0, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
                // If this supervisor is killed, the direct child dies with it.
                prctl(PR_SET_PDEATHSIG, SIGKILL as usize, 0, 0, 0);
                if getppid() == 1 {
                    _exit(1);
                }
                if let Some(path) = &procs_path {
                    write_self_pid(path);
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
            exits: BTreeMap::new(),
            peak_memory: 0,
            clk: clock_ticks(),
            last_pids: BTreeSet::new(),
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
    exits: BTreeMap<u32, i32>,
    peak_memory: u64,
    clk: u64,
    last_pids: BTreeSet<u32>,
}

impl Tree {
    pub fn label(&self) -> &'static str {
        self.label
    }

    pub fn root(&self) -> u32 {
        self.root
    }

    pub fn sample(&mut self) -> io::Result<Sample> {
        let pids = self.members()?;
        let mut live = Vec::new();
        let mut rss_sum = 0_u64;
        for pid in &pids {
            let command = cmdline(*pid);
            let (ppid, ticks) = stat_of(*pid).unwrap_or((0, 0));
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
            exits: self.exits.clone(),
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

fn stat_of(pid: u32) -> Option<(u32, u64)> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let stat = parse_proc_stat(pid, &text)?;
    let ticks = stat.user_ticks.unwrap_or(0) + stat.system_ticks.unwrap_or(0);
    Some((stat.parent, ticks))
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
    let hz = unsafe { sysconf(_SC_CLK_TCK) };
    if hz <= 0 { 100 } else { hz as u64 }
}

fn signal_group(pgid: u32, sig: i32) -> io::Result<()> {
    if pgid == 0 || pgid == std::process::id() {
        return Ok(());
    }
    let rc = unsafe { kill(-(pgid as i32), sig) };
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
    unsafe { kill(pid as i32, sig) };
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

fn c_path(path: &Path) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(OsStr::new(path).as_bytes());
    bytes.push(0);
    bytes
}

/// `open`/`write`/`close` only. The path bytes already exist, so this does not allocate.
fn write_self_pid(path: &[u8]) {
    unsafe {
        let fd = open(path.as_ptr() as *const c_char, O_WRONLY | O_CLOEXEC);
        if fd < 0 {
            return;
        }
        let mut buf = [0_u8; 16];
        let n = fmt_pid(getpid() as u32, &mut buf);
        let _ = write(fd, buf.as_ptr().cast::<c_void>(), n);
        close(fd);
    }
}

fn fmt_pid(mut pid: u32, buf: &mut [u8; 16]) -> usize {
    if pid == 0 {
        buf[0] = b'0';
        return 1;
    }
    let mut tmp = [0_u8; 16];
    let mut i = 0;
    while pid > 0 {
        tmp[i] = b'0' + (pid % 10) as u8;
        pid /= 10;
        i += 1;
    }
    for j in 0..i {
        buf[j] = tmp[i - 1 - j];
    }
    i
}

static STOP: AtomicBool = AtomicBool::new(false);
const SIGHUP: i32 = 1;
const SIGPIPE: i32 = 13;
const SIGSTOP: i32 = 19;
const SIGCONT: i32 = 18;

/// The signals `aeon run` catches for its control table (T1483), each kept
/// in arrival order with its sender. HUP, INT and TERM also set the stop
/// flag. KILL and STOP cannot be caught; ILL, TRAP, ABRT, BUS, FPE, SEGV and
/// SYS keep their default, since a handler that returns from a real fault
/// faults again. CHLD, PIPE, TTIN and TTOU are the wrapper's own (D3): never
/// caught, and PIPE is ignored as Rust starts it.
pub(crate) const CAUGHT: [i32; 17] = [
    1, 2, 3, 10, 12, 14, 15, 18, 20, 23, 24, 25, 26, 27, 28, 29, 30,
];

/// Received signals, in arrival order (D5: nothing merged or reordered by
/// number). A slot holds `1 << 63 | pid << 8 | signal`; 0 is empty. The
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
    pub fn pause(&self) -> io::Result<&'static str> {
        if let Some(dir) = &self.cgroup
            && fs::write(dir.join("cgroup.freeze"), b"1").is_ok()
        {
            return Ok("cgroup.freeze");
        }
        self.signal_all(SIGSTOP)?;
        Ok("SIGSTOP to the group")
    }

    /// Resume, by the same means.
    pub fn resume(&self) -> io::Result<&'static str> {
        if let Some(dir) = &self.cgroup
            && fs::write(dir.join("cgroup.freeze"), b"0").is_ok()
        {
            return Ok("cgroup.freeze");
        }
        self.signal_all(SIGCONT)?;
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

pub fn clear_stop() {
    STOP.store(false, Ordering::SeqCst);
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
    fn ticks_handle_zero_frequency_and_fractional_seconds() {
        assert_eq!(ticks_to_ms(3, 0), 0);
        assert_eq!(ticks_to_ms(3, 100), 30);
    }

    #[test]
    fn pid_write_and_cgroup_verification() -> io::Result<()> {
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("aeon-cgroup-{pid}"));
        fs::create_dir(&dir)?;
        let procs = dir.join("cgroup.procs");
        fs::File::create_new(&procs)?;
        write_self_pid(&c_path(&procs));
        assert_eq!(verified_cgroup(dir.clone(), pid).as_ref(), Some(&dir));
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
    fn the_wrapper_catches_its_control_signals_only() {
        // D3: CHLD, PIPE, TTIN and TTOU are never caught; faults keep their
        // default; every other catchable signal is caught for the table.
        for name in crate::signals::POSIX {
            let s = crate::signals::by_name(name).unwrap();
            let fault = matches!(
                name,
                "ILL" | "TRAP" | "ABRT" | "BUS" | "FPE" | "SEGV" | "SYS"
            );
            let own = matches!(name, "CHLD" | "PIPE" | "TTIN" | "TTOU");
            let expected = crate::signals::catchable(s) && !fault && !own;
            assert_eq!(CAUGHT.contains(&s.number()), expected, "{name}");
        }
    }

    #[test]
    fn received_signals_keep_order_repeats_and_sender() {
        // D5: TSTP then CONT stays in that order; USR1 twice is twice.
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

    #[test]
    fn fmt_pid_writes_decimal() {
        let mut buf = [0_u8; 16];
        assert_eq!(fmt_pid(0, &mut buf), 1);
        assert_eq!(&buf[..1], b"0");
        assert_eq!(fmt_pid(1500, &mut buf), 4);
        assert_eq!(&buf[..4], b"1500");
    }
}
