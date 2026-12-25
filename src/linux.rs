// SPDX-License-Identifier: BSD-3-Clause
//! Linux baseline for one visible network namespace.
use crate::{CpuTicks, HostSample, Pid, ProcessSample, Protocol, Snapshot, SocketRow, recognize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

/// Paths are relative to proc ("" lists its root). Implementations must bound
/// reads and listings and return errors on truncation or partial enumeration.
/// File contents and symlink targets may use lossy UTF-8 for non-text bytes.
pub trait ProcSource {
    fn list(&self, path: &str) -> io::Result<Vec<String>>;
    fn read(&self, path: &str) -> io::Result<String>;
    fn link(&self, path: &str) -> io::Result<String>;
}

/// Supply clock, boot identity and USER_HZ externally. A failed root listing
/// is a collection gap and the caller should reset its reducer. A process
/// without a sure identity is left out: it can belong to no tree.
pub fn collect(
    source: &dyn ProcSource,
    boot: u128,
    monotonic: Duration,
    process_ticks_per_second: u64,
) -> io::Result<Snapshot> {
    let names = source.list("")?;
    let tables = Tables::read(source);
    let mut snapshot = Snapshot {
        boot,
        monotonic,
        process_ticks_per_second,
        host: source.read("stat").map(|s| host(&s)).unwrap_or_default(),
        ..Default::default()
    };
    for pid in names
        .iter()
        .filter_map(|name| name.parse::<Pid>().ok())
        .filter(|&p| p != 0)
    {
        let stat = || {
            source
                .read(&format!("{pid}/stat"))
                .ok()
                .and_then(|s| process(pid, &s))
        };
        let Some(mut row) = stat() else { continue };
        row.command = command(source, pid);
        row.shell = read_command(source, pid, crate::recognition::shell);
        row.entry = crate::recognition::unless_a_tool(row.command.as_ref(), || {
            let exe = source.link(&format!("{pid}/exe")).ok()?;
            recognize(&exe, &[]).or_else(|| {
                if !matches!(exe.rsplit('/').next(), Some("node" | "node.exe")) {
                    return None;
                }
                let cmd = source.read(&format!("{pid}/cmdline")).ok()?;
                let args: Vec<_> = cmd.split('\0').skip(1).take(2).collect();
                recognize(&exe, &args)
            })
        });
        row.resident_bytes = source
            .read(&format!("{pid}/status"))
            .ok()
            .and_then(|s| rss(&s));
        descriptors(source, pid, &tables, &mut row);
        // Discard mixed observations if the process exited or the PID changed hands.
        if stat().is_some_and(|end| end.start == row.start) {
            snapshot.processes.insert(pid, row);
        }
    }
    Ok(snapshot)
}

/// Full argv, cwd and title (/proc comm) of a candidate image. A process
/// whose command line cannot be read records nothing.
pub fn command(source: &dyn ProcSource, pid: Pid) -> Option<crate::Command> {
    read_command(source, pid, crate::candidate)
}

/// The command of a process of any image.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn any_command(source: &dyn ProcSource, pid: Pid) -> Option<crate::Command> {
    read_command(source, pid, |_| true)
}

fn read_command(
    source: &dyn ProcSource,
    pid: Pid,
    wanted: fn(&str) -> bool,
) -> Option<crate::Command> {
    let image = source.link(&format!("{pid}/exe")).ok()?;
    if !wanted(&image) {
        return None;
    }
    let cmd = source.read(&format!("{pid}/cmdline")).ok()?;
    let mut parts: Vec<String> = cmd.split('\0').map(str::to_owned).collect();
    if parts.last().is_some_and(String::is_empty) {
        parts.pop();
    }
    if parts.is_empty() {
        return None;
    }
    let argv0 = parts.remove(0);
    Some(crate::Command {
        image: crate::recognition::known_as(image, &argv0),
        argv: parts,
        cwd: source.link(&format!("{pid}/cwd")).ok(),
        title: source
            .read(&format!("{pid}/comm"))
            .ok()
            .map(|t| t.trim_end_matches('\n').to_owned()),
    })
}

/// Identity and CPU fields from one `/proc/<pid>/stat` line.
///
/// `comm` may contain spaces and parentheses. `user_ticks` and `system_ticks`
/// stay empty when those counters are present but not numbers; a missing
/// `starttime` rejects the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcStat {
    pub parent: Pid,
    pub pgrp: Pid,
    pub user_ticks: Option<u64>,
    pub system_ticks: Option<u64>,
    /// `cutime` and `cstime` together: the children it waited for.
    pub waited_ticks: Option<u64>,
    pub start_ticks: u64,
    /// State `R`: running or runnable.
    pub runnable: bool,
    /// `num_threads`; None when not a number.
    pub threads: Option<u64>,
}

pub fn parse_proc_stat(pid: Pid, text: &str) -> Option<ProcStat> {
    let (id, rest) = text.split_once(" (")?;
    if id.parse::<Pid>().ok()? != pid {
        return None;
    }
    let mut fields = rest.rsplit_once(')')?.1.split_ascii_whitespace();
    let state = fields.next()?;
    let parent = fields.next()?.parse().ok()?;
    let pgrp = fields.next()?.parse().ok()?;
    // After pgrp: session, tty, tpgid, flags, minflt, cminflt, majflt, cmajflt, then utime.
    let user_ticks = fields.nth(8).and_then(|s| s.parse().ok());
    let system_ticks = fields.next().and_then(|s| s.parse().ok());
    // After stime: cutime, cstime, priority, nice, num_threads, itrealvalue, then starttime.
    let mut waited = || fields.next().and_then(|s| s.parse::<u64>().ok());
    let waited_ticks = waited().zip(waited()).map(|(user, system)| user + system);
    let threads = fields.nth(2).and_then(|s| s.parse().ok());
    let start_ticks = fields.nth(1)?.parse().ok()?;
    Some(ProcStat {
        parent,
        pgrp,
        user_ticks,
        system_ticks,
        waited_ticks,
        start_ticks,
        runnable: state == "R",
        threads,
    })
}

pub(crate) fn process(pid: Pid, text: &str) -> Option<ProcessSample> {
    let stat = parse_proc_stat(pid, text)?;
    Some(ProcessSample {
        parent: Some(stat.parent),
        start: stat.start_ticks,
        cpu: stat
            .user_ticks
            .zip(stat.system_ticks)
            .map(|(user, system)| CpuTicks { user, system }),
        waited: stat.waited_ticks,
        runnable: Some(stat.runnable),
        threads: stat.threads,
        ..Default::default()
    })
}

fn rss(text: &str) -> Option<u64> {
    vm_bytes(text, "VmRSS")
}

/// Resident or peak counter from `/proc/<pid>/status`, in bytes.
pub(crate) fn vm_bytes(text: &str, key: &str) -> Option<u64> {
    let mut prefix = String::from(key);
    prefix.push(':');
    let mut fields = text
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))?
        .split_ascii_whitespace();
    let kb = fields.next()?.parse::<u64>().ok()?;
    if fields.next()? != "kB" || fields.next().is_some() {
        return None;
    }
    kb.checked_mul(1024)
}

pub(crate) fn host(text: &str) -> HostSample {
    let mut sample = HostSample::default();
    for line in text.lines() {
        let mut words = line.split_ascii_whitespace();
        let Some(label) = words.next() else { continue };
        if label == "cpu" {
            // Guest ticks are already included in user and nice.
            let ticks: Vec<_> = words.take(8).collect();
            if ticks.len() < 4 {
                continue;
            }
            let sum = |busy: bool| {
                ticks
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !busy || !matches!(i, 3 | 4))
                    .try_fold(0u64, |n, (_, v)| n.checked_add(v.parse().ok()?))
            };
            sample.total = sum(false);
            sample.non_idle = sample.total.and_then(|_| sum(true));
        } else if label
            .strip_prefix("cpu")
            .is_some_and(|n| n.parse::<u32>().is_ok())
        {
            sample.logical_cpus += 1;
        }
    }
    sample
}

/// How many descriptors the process has open, and its sockets. Nothing when
/// they cannot be listed.
fn descriptors(source: &dyn ProcSource, pid: Pid, tables: &Tables, row: &mut ProcessSample) {
    let dir = format!("{pid}/fd");
    let Ok(entries) = source.list(&dir) else {
        return;
    };
    let mut open = 0;
    let mut unknown = false;
    let mut inodes = BTreeSet::new();
    for fd in entries.iter().filter_map(|s| s.parse::<u32>().ok()) {
        open += 1;
        let target = source.link(&format!("{dir}/{fd}")).unwrap_or_default();
        match socket_inode(&target) {
            Some(inode) => _ = inodes.insert(inode),
            None => {
                let known = ["/", "pipe:[", "anon_inode:"];
                unknown |= !known.iter().any(|kind| target.starts_with(kind));
            }
        }
    }
    row.open_resources = Some(open);
    let sockets: Vec<_> = inodes
        .iter()
        .filter_map(|i| tables.rows.get(i).cloned())
        .collect();
    row.sockets_incomplete = unknown || (!tables.complete && sockets.len() < inodes.len());
    if !row.sockets_incomplete || !sockets.is_empty() {
        row.sockets = Some(sockets);
    }
}

fn socket_inode(link: &str) -> Option<u64> {
    link.strip_prefix("socket:[")?
        .strip_suffix(']')?
        .parse()
        .ok()
        .filter(|&i| i != 0)
}

struct Tables {
    rows: BTreeMap<u64, SocketRow>,
    complete: bool,
}

impl Tables {
    fn read(source: &dyn ProcSource) -> Self {
        let mut tables = Self {
            rows: BTreeMap::new(),
            complete: true,
        };
        for (path, protocol, v6) in [
            ("net/tcp", Protocol::Tcp, false),
            ("net/tcp6", Protocol::Tcp, true),
            ("net/udp", Protocol::Udp, false),
            ("net/udp6", Protocol::Udp, true),
        ] {
            let Ok(text) = source.read(path) else {
                tables.complete = false;
                continue;
            };
            let mut lines = text.lines().filter(|line| !line.trim().is_empty());
            if !lines
                .next()
                .is_some_and(|line| line.contains("local_address"))
            {
                tables.complete = false;
                continue;
            }
            for line in lines {
                match socket(line, protocol, v6) {
                    Some((0, _)) => (), // no owning fd
                    Some((inode, row)) => {
                        tables.rows.insert(inode, row);
                    }
                    None => tables.complete = false,
                }
            }
        }
        tables
    }
}

fn socket(line: &str, protocol: Protocol, v6: bool) -> Option<(u64, SocketRow)> {
    let mut fields = line.split_ascii_whitespace();
    let local = endpoint(fields.nth(1)?, v6)?;
    let peer = endpoint(fields.next()?, v6)?;
    let state = fields.next()?;
    if state.len() != 2 || !state.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let inode = fields.nth(5)?.parse::<u64>().ok()?;
    Some((
        inode,
        SocketRow {
            id: Some(inode.into()),
            protocol,
            local,
            remote: (!peer.ip().is_unspecified() || peer.port() != 0).then_some(peer),
            state: Some(state.into()),
        },
    ))
}

fn endpoint(text: &str, v6: bool) -> Option<SocketAddr> {
    let (hex, port) = text.split_once(':')?;
    if hex.len() != if v6 { 32 } else { 8 }
        || !hex.bytes().all(|b| b.is_ascii_hexdigit())
        || port.len() != 4
        || !port.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    // Kernel prints native-endian 32-bit address words and a numeric port.
    let word = |i| {
        Some(
            u32::from_str_radix(hex.get(i..i + 8)?, 16)
                .ok()?
                .to_ne_bytes(),
        )
    };
    let ip = if v6 {
        let mut bytes = [0; 16];
        for (i, chunk) in bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *chunk = word(i * 8)?;
        }
        IpAddr::from(bytes)
    } else {
        IpAddr::from(word(0)?)
    };
    Some(SocketAddr::new(ip, u16::from_str_radix(port, 16).ok()?))
}

#[cfg(test)]
mod command_tests {
    use super::*;

    struct Fake;
    impl ProcSource for Fake {
        fn list(&self, _: &str) -> io::Result<Vec<String>> {
            Ok(Vec::new())
        }
        fn read(&self, path: &str) -> io::Result<String> {
            match path {
                "7/cmdline" => Ok("python3\0-m\0aider\0--model\0x\0".into()),
                "7/comm" => Ok("python3\n".into()),
                "6/cmdline" => Ok("rg\0--ant-search-server\0".into()),
                _ => Err(io::ErrorKind::NotFound.into()),
            }
        }
        fn link(&self, path: &str) -> io::Result<String> {
            match path {
                "7/exe" | "8/exe" => Ok("/usr/bin/python3.12".into()),
                "7/cwd" => Ok("/w/T1450".into()),
                "9/exe" => Ok("/usr/bin/bash".into()),
                "6/exe" => Ok("/opt/claude-code/claude".into()),
                _ => Err(io::ErrorKind::NotFound.into()),
            }
        }
    }

    #[test]
    fn candidate_command_argv_cwd_title() {
        let c = command(&Fake, 7).unwrap();
        assert_eq!(c.argv, ["-m", "aider", "--model", "x"]);
        assert_eq!(c.cwd.as_deref(), Some("/w/T1450"));
        assert_eq!(c.title.as_deref(), Some("python3"));
        // Exited before its command line was read: nothing.
        assert!(command(&Fake, 8).is_none());
        // Not a candidate image: not read.
        assert!(command(&Fake, 9).is_none());
        // The CLI as its built-in search tool goes by that name.
        assert_eq!(command(&Fake, 6).unwrap().image, "rg");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_state_r_is_runnable() {
        let line = |state: &str| {
            format!("42 (a (b) c) {state} 1 42 42 0 -1 0 0 0 0 0 7 3 0 0 20 0 1 0 99 0 0")
        };
        assert!(parse_proc_stat(42, &line("R")).unwrap().runnable);
        for state in ["S", "D", "Z", "T"] {
            assert!(!parse_proc_stat(42, &line(state)).unwrap().runnable);
        }
        assert_eq!(process(42, &line("R")).unwrap().runnable, Some(true));
        let stat = parse_proc_stat(42, &line("R")).unwrap();
        assert_eq!((stat.threads, stat.start_ticks), (Some(1), 99));
        // utime 7 and stime 3 are its own; cutime and cstime are those of
        // the children it waited for.
        let waited = line("S").replace(" 7 3 0 0 20 ", " 7 3 40 2 20 ");
        let sample = process(42, &waited).unwrap();
        assert_eq!(sample.waited, Some(42));
        assert_eq!(sample.cpu.map(|c| (c.user, c.system)), Some((7, 3)));
        assert_eq!(parse_proc_stat(42, &waited).unwrap().threads, Some(1));
        assert_eq!(process(42, &line("S")).unwrap().waited, Some(0));
        assert_eq!(process(42, &line("S")).unwrap().threads, Some(1));
    }
}
