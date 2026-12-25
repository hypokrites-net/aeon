// SPDX-License-Identifier: BSD-3-Clause
//! Read-only source for the baseline collector. No job or debug privileges.
use super::list::living;
use super::{
    OpenProcess, Owned, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ, boot_ms, command_line,
    current_directory, filetime, image_name, times, window_title,
};
use crate::run::condition::{Machine, Proc};
use crate::windows::{Endpoint, OwnerRow, Process, SystemTimes, Table, WindowsSource, collect};
use std::collections::BTreeMap;
use std::{io, time::Duration};
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, FILETIME};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetExtendedUdpTable, TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetSystemTimes,
};

// MIB_*ROW_OWNER_PID records consist of DWORDs, with network-order address bytes.
fn decode(table: Table, words: &[u32]) -> io::Result<Vec<OwnerRow>> {
    let (width, local, remote, state) = match table {
        Table::Tcp4 => (6, 1, 3, 0),
        Table::Tcp6 => (14, 0, 6, 12),
        Table::Udp4 => (3, 0, 0, 0),
        Table::Udp6 => (7, 0, 0, 0),
    };
    let Some((&count, data)) = words.split_first() else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    if count as usize > data.len() / width {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(data
        .chunks_exact(width)
        .take(count as usize)
        .map(|r| {
            let endpoint = |i: usize| {
                if matches!(table, Table::Tcp4 | Table::Udp4) {
                    Endpoint {
                        ip: r[i].to_ne_bytes().into(),
                        scope: 0,
                        port: r[i + 1],
                    }
                } else {
                    let mut ip = [0; 16];
                    for (chunk, word) in ip.as_chunks_mut::<4>().0.iter_mut().zip(&r[i..]) {
                        chunk.copy_from_slice(&word.to_ne_bytes());
                    }
                    Endpoint {
                        ip: ip.into(),
                        scope: r[i + 4],
                        port: r[i + 5],
                    }
                }
            };
            OwnerRow {
                pid: r[width - 1],
                id: None,
                local: endpoint(local),
                tcp: (remote != 0).then(|| (endpoint(remote), r[state])),
            }
        })
        .collect())
}

/// Full argv, cwd and title of a candidate image; None when the command
/// line cannot be read (the process left first). cwd/title skip on failure.
fn command(pid: u32, image: &str) -> Option<crate::Command> {
    crate::candidate(image).then(|| read_command(pid, image))?
}

pub(crate) fn read_command(pid: u32, image: &str) -> Option<crate::Command> {
    let h = Owned::new(unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid)
    })
    .or_else(|_| open(pid))
    .ok()?;
    let mut argv = crate::split_windows(&command_line(h.raw())?);
    if argv.is_empty() {
        return None;
    }
    let argv0 = argv.remove(0);
    // The full path tells a desktop app's own processes from its CLI.
    let image = image_name(h.raw()).unwrap_or_else(|| image.to_owned());
    Some(crate::Command {
        image: crate::recognition::known_as(image, &argv0),
        argv,
        cwd: current_directory(h.raw()),
        title: window_title(h.raw()).filter(|t| !t.is_empty()),
    })
}

/// What a start event's pid shows, read at once: the image file name (as
/// Toolhelp names it), argv, cwd and title. None once the process left.
pub(crate) fn observed(pid: u32, parent: u32) -> Option<crate::Observed> {
    let path = image_name(open(pid).ok()?.raw())?;
    let image = crate::words::file_name(&path).to_owned();
    let c = command(pid, &image)?;
    Some(crate::Observed {
        pid,
        parent: Some(parent),
        image: c.image,
        argv: c.argv,
        cwd: c.cwd,
        title: c.title,
    })
}

fn open(pid: u32) -> io::Result<Owned> {
    Owned::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })
}

/// FILETIME ticks (100 ns since 1601) as milliseconds since 1970.
fn unix_ms(ticks: u64) -> u64 {
    (ticks / 10_000).saturating_sub(11_644_473_600_000)
}

/// The processes of this machine now.
pub(crate) fn machine() -> io::Result<Machine> {
    let told = |(pid, p): (u32, super::list::Listed)| {
        let wrapper = p.name.eq_ignore_ascii_case("aeon.exe")
            && read_command(pid, &p.name)
                .is_some_and(|c| crate::recognition::is_aeon_run(&c.image, &c.argv));
        let proc = Proc {
            parent: p.parent,
            start: p.start,
            began: unix_ms(p.start),
            name: p.name,
            bytes: p.memory,
            wrapper,
            stopped: p.suspended,
        };
        (pid, proc)
    };
    Ok(Machine {
        now: crate::run::condition::clock(),
        boot: boot_ms(),
        id: String::new(),
        own: std::process::id(),
        procs: living()?.into_iter().map(told).collect(),
    })
}

/// How long a command read before stands for its process.
const COMMAND: Duration = Duration::from_secs(10);

/// The commands of the processes read before, for a view that lists them
/// again and again. Arguments never change, folder and title seldom.
#[derive(Default)]
pub(crate) struct Commands(std::cell::RefCell<std::collections::HashMap<u32, Read>>);

struct Read {
    start: u64,
    at: std::time::Instant,
    command: Option<crate::Command>,
    seen: bool,
}

impl Commands {
    /// The command of `pid` by `read`, unless one of the same process stands.
    fn get(
        &self,
        pid: u32,
        start: u64,
        now: std::time::Instant,
        read: impl FnOnce() -> Option<crate::Command>,
    ) -> Option<crate::Command> {
        let mut all = self.0.borrow_mut();
        if let Some(old) = all.get_mut(&pid)
            && old.start == start
            && now.duration_since(old.at) < COMMAND
        {
            old.seen = true;
            return old.command.clone();
        }
        let command = read();
        // One that could not be read now may be next time.
        if command.is_some() {
            let new = Read {
                start,
                at: now,
                command: command.clone(),
                seen: true,
            };
            all.insert(pid, new);
        }
        command
    }

    /// Forget the processes this list did not have.
    fn sweep(&self) {
        let mut all = self.0.borrow_mut();
        all.retain(|_, read| std::mem::take(&mut read.seen));
    }

    pub fn sample(&self, elapsed: Duration) -> io::Result<crate::Snapshot> {
        let sample = sampled(&Source(Some(self)), elapsed);
        self.sweep();
        sample
    }
}

struct Source<'a>(Option<&'a Commands>);

impl Source<'_> {
    fn command(&self, pid: u32, start: u64, image: &str) -> Option<crate::Command> {
        let read = || read_command(pid, image);
        match self.0 {
            Some(kept) => kept.get(pid, start, std::time::Instant::now(), read),
            None => read(),
        }
    }
}

impl WindowsSource for Source<'_> {
    fn processes(&self) -> io::Result<Vec<Process>> {
        let told = |(pid, p): (u32, super::list::Listed)| {
            let command = |wanted: bool| wanted.then(|| self.command(pid, p.start, &p.name))?;
            Process {
                pid,
                parent: p.parent,
                command: command(crate::candidate(&p.name)),
                shell: command(crate::recognition::shell(&p.name)),
                image: p.name,
                start: p.start,
                cpu: p.cpu,
                memory: p.memory,
                handles: p.handles,
                threads: p.threads,
                runnable: p.runnable,
            }
        };
        Ok(living()?.into_iter().map(told).collect())
    }
    fn starts(&self) -> io::Result<BTreeMap<u32, u64>> {
        Ok(living()?
            .into_iter()
            .map(|(pid, p)| (pid, p.start))
            .collect())
    }
    fn system_times(&self) -> io::Result<SystemTimes> {
        let mut t = [FILETIME::default(); 3];
        let [idle, kernel, user] = &mut t;
        if unsafe { GetSystemTimes(idle, kernel, user) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let [idle, kernel, user] = t;
        Ok(SystemTimes {
            idle: filetime(idle),
            kernel: filetime(kernel),
            user: filetime(user),
        })
    }
    fn owners(&self, table: Table) -> io::Result<Vec<OwnerRow>> {
        let family = if matches!(table, Table::Tcp4 | Table::Udp4) {
            AF_INET
        } else {
            AF_INET6
        };
        let family = family.into();
        let mut buf = vec![0u32; 1024];
        for _ in 0..3 {
            let mut bytes = (buf.len() * 4) as u32;
            let ptr = buf.as_mut_ptr().cast();
            let code = unsafe {
                match table {
                    Table::Tcp4 | Table::Tcp6 => {
                        GetExtendedTcpTable(ptr, &mut bytes, 0, family, TCP_TABLE_OWNER_PID_ALL, 0)
                    }
                    _ => GetExtendedUdpTable(ptr, &mut bytes, 0, family, UDP_TABLE_OWNER_PID, 0),
                }
            };
            match code {
                0 => return decode(table, &buf),
                ERROR_INSUFFICIENT_BUFFER if bytes <= 16 << 20 => {
                    buf.resize(bytes.div_ceil(4) as usize, 0)
                }
                _ => return Err(io::Error::from_raw_os_error(code as i32)),
            }
        }
        Err(io::ErrorKind::WouldBlock.into())
    }
}

pub(crate) fn sample_agents(elapsed: Duration) -> io::Result<crate::Snapshot> {
    sampled(&Source(None), elapsed)
}

fn sampled(source: &Source, elapsed: Duration) -> io::Result<crate::Snapshot> {
    let cpus = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
    collect(source, 0, elapsed, cpus)
}

/// The live view's quick figures: no list of all processes is made.
pub(crate) struct Os;

/// The physical memory in use, and all of it.
pub(crate) fn physical() -> Option<(u64, u64)> {
    let mut m = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    let read = unsafe { GlobalMemoryStatusEx(&mut m) } != 0 && m.ullTotalPhys > 0;
    let used = m.ullTotalPhys.saturating_sub(m.ullAvailPhys);
    read.then_some((used, m.ullTotalPhys))
}

impl crate::live::Machine for Os {
    fn host(&self) -> crate::HostSample {
        let cpus = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
        crate::windows::host(Source(None).system_times().ok(), cpus)
    }
    fn memory(&self) -> Option<f64> {
        physical().map(|(used, total)| used as f64 / total as f64)
    }
    fn times(&self, pid: u32) -> io::Result<(u64, Option<crate::CpuTicks>)> {
        let gone = |e: io::Error| match super::gone(&e) {
            true => io::ErrorKind::NotFound.into(),
            false => e,
        };
        let (start, cpu) = times(open(pid).map_err(gone)?.raw())?;
        Ok((start, Some(cpu)))
    }
    fn hz(&self) -> u64 {
        10_000_000
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_names_the_programs_full_path() {
        // This test's own process: Toolhelp gives only a file name, and the
        // folder is what tells a desktop app from its CLI.
        let exe = std::env::current_exe().unwrap();
        let c = command(std::process::id(), "claude.exe").unwrap();
        assert!(c.image.eq_ignore_ascii_case(&exe.display().to_string()));
    }

    #[test]
    fn the_machine_has_this_process_and_started_before_it() {
        let m = machine().unwrap();
        let p = &m.procs[&m.own];
        assert!(!p.wrapper && !p.stopped);
        assert!(
            m.boot < p.began && p.began <= m.now + 1000,
            "{} {}",
            m.boot,
            p.began
        );
        assert_eq!(unix_ms(116_444_736_000_010_000), 1);
        // Its parent started no later.
        if let Some(parent) = m.procs.get(&p.parent) {
            assert!(parent.start <= p.start || parent.name.is_empty());
        }
    }

    #[test]
    fn a_command_is_read_again_after_ten_seconds_or_for_another_process() {
        let kept = Commands::default();
        let t0 = std::time::Instant::now();
        let get = |start, after, name: &str| {
            let image = name.to_owned();
            let new = || {
                Some(crate::Command {
                    image,
                    ..Default::default()
                })
            };
            kept.get(7, start, t0 + after, new).unwrap().image
        };
        let second = Duration::from_secs(1);
        assert_eq!(get(1, Duration::ZERO, "a"), "a");
        assert_eq!(get(1, second * 9, "b"), "a");
        assert_eq!(get(1, COMMAND, "c"), "c");
        // Another process of this number.
        assert_eq!(get(2, COMMAND, "d"), "d");
        // Not in the next list: forgotten.
        kept.sweep();
        assert_eq!(get(2, COMMAND, "f"), "d");
        kept.sweep();
        kept.sweep();
        assert_eq!(get(2, COMMAND, "g"), "g");
        // The real thing says the same with and without.
        let own = std::process::id();
        let (kept, zero) = (Commands::default(), Duration::ZERO);
        kept.sample(zero).unwrap();
        let (again, plain) = (kept.sample(zero).unwrap(), sample_agents(zero).unwrap());
        assert_eq!(again.processes[&own].command, plain.processes[&own].command);
        assert_eq!(again.processes[&own].start, plain.processes[&own].start);
    }

    #[test]
    fn owner_table_layouts() {
        for (table, width) in [
            (Table::Tcp4, 6),
            (Table::Tcp6, 14),
            (Table::Udp4, 3),
            (Table::Udp6, 7),
        ] {
            let mut words = vec![0; width + 1];
            words[0] = 1;
            words[width] = 42;
            assert!(decode(table, &words[..width]).is_err());
            let row = decode(table, &words).unwrap()[0];
            assert_eq!(row.pid, 42);
            assert_eq!(
                row.tcp.is_some(),
                matches!(table, Table::Tcp4 | Table::Tcp6)
            );
            assert_eq!(row.local.ip.is_ipv6(), width >= 7);
        }
    }

    #[test]
    fn decode_handles_empty_and_malformed_tables() {
        for table in [Table::Tcp4, Table::Tcp6, Table::Udp4, Table::Udp6] {
            assert!(decode(table, &[]).is_err());
            assert!(decode(table, &[0]).unwrap().is_empty());
        }
        assert!(decode(Table::Tcp4, &[1, 0, 0, 0, 0, 0]).is_err());
        assert!(decode(Table::Tcp6, &[u32::MAX]).is_err());
    }

    #[test]
    fn decode_preserves_distinct_endpoint_fields_and_ignores_trailing_words() {
        let v4 = [1, 7, 0x0403_0201, 8081, 0x0807_0605, 443, 9001, 0xfeed_beef];
        let row = decode(Table::Tcp4, &v4).unwrap().remove(0);
        assert_eq!(row.local.ip.to_string(), "1.2.3.4");
        assert_eq!(row.local.port, 8081);
        let (remote, state) = row.tcp.unwrap();
        assert_eq!(remote.ip.to_string(), "5.6.7.8");
        assert_eq!(remote.port, 443);
        assert_eq!(state, 7);
        assert_eq!(row.pid, 9001);

        let v6 = [
            1,
            0x0403_0201,
            0x0807_0605,
            0x0c0b_0a09,
            0x100f_0e0d,
            17,
            8082,
            0x1413_1211,
            0x1817_1615,
            0x1c1b_1a19,
            0x201f_1e1d,
            23,
            8443,
            5,
            9002,
        ];
        let row = decode(Table::Tcp6, &v6).unwrap().remove(0);
        assert_eq!(row.local.ip.to_string(), "102:304:506:708:90a:b0c:d0e:f10");
        assert_eq!(row.local.scope, 17);
        assert_eq!(row.local.port, 8082);
        let (remote, state) = row.tcp.unwrap();
        assert_eq!(
            remote.ip.to_string(),
            "1112:1314:1516:1718:191a:1b1c:1d1e:1f20"
        );
        assert_eq!(remote.scope, 23);
        assert_eq!(remote.port, 8443);
        assert_eq!(state, 5);
        assert_eq!(row.pid, 9002);
    }
}
