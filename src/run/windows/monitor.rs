// SPDX-License-Identifier: BSD-3-Clause
//! Read-only source for the baseline collector. No job or debug privileges.
use super::{
    Filetime, GetProcessTimes, OpenProcess, Owned, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_VM_READ, command_line, current_directory, filetime, image_name, memory, process_briefs,
    window_title,
};
use crate::windows::{
    Endpoint, OwnerRow, Process, ProcessTimes, SystemTimes, Table, WindowsSource, collect,
};
use std::{ffi::c_void, io, time::Duration};

#[link(name = "iphlpapi")]
unsafe extern "system" {
    fn GetExtendedTcpTable(
        buf: *mut c_void,
        bytes: *mut u32,
        sort: i32,
        family: u32,
        class: u32,
        reserved: u32,
    ) -> u32;
    fn GetExtendedUdpTable(
        buf: *mut c_void,
        bytes: *mut u32,
        sort: i32,
        family: u32,
        class: u32,
        reserved: u32,
    ) -> u32;
}
unsafe extern "system" {
    fn GetProcessHandleCount(handle: *mut c_void, count: *mut u32) -> i32;
    fn GetSystemTimes(idle: *mut Filetime, kernel: *mut Filetime, user: *mut Filetime) -> i32;
    fn GetActiveProcessorCount(group: u16) -> u32;
}
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, buf: *mut c_void, len: u32, ret: *mut u32) -> i32;
}

// SYSTEM_PROCESS_INFORMATION / SYSTEM_THREAD_INFORMATION on 64-bit Windows.
const PROCESS_PID: usize = 0x50;
const PROCESS_THREADS: usize = 0x100;
const THREAD_SIZE: usize = 0x50;
const THREAD_STATE: usize = 0x44;

/// Per pid, whether a thread is Ready (1), Running (2), Standby (3) or
/// DeferredReady (7), from a SystemProcessInformation buffer.
fn thread_states(buf: &[u8]) -> io::Result<std::collections::BTreeMap<u32, (bool, u64)>> {
    let bad = || io::Error::from(io::ErrorKind::InvalidData);
    let word = |at: usize, n: usize| -> io::Result<u64> {
        let b = buf.get(at..at + n).ok_or_else(bad)?;
        let mut a = [0u8; 8];
        a[..n].copy_from_slice(b);
        Ok(u64::from_le_bytes(a))
    };
    let mut out = std::collections::BTreeMap::new();
    let mut at = 0usize;
    loop {
        let next = word(at, 4)? as usize;
        let threads = word(at + 4, 4)? as usize;
        let pid = u32::try_from(word(at + PROCESS_PID, 8)?).map_err(|_| bad())?;
        let mut runnable = false;
        for i in 0..threads {
            let state = word(at + PROCESS_THREADS + i * THREAD_SIZE + THREAD_STATE, 4)?;
            runnable |= matches!(state, 1 | 2 | 3 | 7);
        }
        out.insert(pid, (runnable, threads as u64));
        if next == 0 {
            return Ok(out);
        }
        at = at.checked_add(next).ok_or_else(bad)?;
    }
}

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

/// A shell's image and arguments.
fn shell(pid: u32, image: &str) -> Option<crate::Command> {
    crate::recognition::shell(image).then(|| read_command(pid, image))?
}

fn read_command(pid: u32, image: &str) -> Option<crate::Command> {
    let h = Owned::new(unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid)
    })
    .or_else(|_| open(pid))
    .ok()?;
    let mut argv = crate::split_windows(&command_line(h.raw())?);
    if argv.is_empty() {
        return None;
    }
    argv.remove(0);
    Some(crate::Command {
        // The full path tells a desktop app's own processes from its CLI.
        image: image_name(h.raw()).unwrap_or_else(|| image.to_owned()),
        argv,
        cwd: current_directory(h.raw()),
        title: window_title(h.raw()).filter(|t| !t.is_empty()),
    })
}

/// What a start event's pid shows, read at once: the image file name (as
/// Toolhelp names it), argv, cwd and title. None once the process left.
pub(crate) fn observed(pid: u32, parent: u32) -> Option<crate::Observed> {
    let path = image_name(open(pid).ok()?.raw())?;
    let image = path.rsplit(['\\', '/']).next().unwrap_or(&path).to_owned();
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

// Accept only ordinary quoted or bare paths. Stop before any prompt arguments.
fn launcher_args(mut cmd: &str) -> Vec<String> {
    let mut args = Vec::new();
    for index in 0..3 {
        cmd = cmd.trim_start();
        let word;
        if let Some(rest) = cmd.strip_prefix('"') {
            let Some((path, tail)) = rest.split_once('"') else {
                break;
            };
            if path.ends_with('\\') || (!tail.is_empty() && !tail.starts_with(char::is_whitespace))
            {
                break;
            }
            (word, cmd) = (path, tail);
        } else {
            (word, cmd) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
            if word.is_empty() || word.contains('"') {
                break;
            }
        }
        if index > 0 {
            args.push(word.to_owned());
            if word != "--" {
                break;
            }
        }
    }
    args
}

struct Source;
impl WindowsSource for Source {
    #[cfg(target_pointer_width = "64")]
    fn runnable(&self) -> io::Result<std::collections::BTreeMap<u32, (bool, u64)>> {
        // SystemProcessInformation; grow on STATUS_INFO_LENGTH_MISMATCH.
        let mut buf = vec![0u64; 1 << 16];
        for _ in 0..4 {
            let mut need = 0u32;
            let len = u32::try_from(buf.len() * 8).map_err(io::Error::other)?;
            let code =
                unsafe { NtQuerySystemInformation(5, buf.as_mut_ptr().cast(), len, &mut need) };
            match code {
                0 => {
                    let bytes: Vec<u8> = buf.iter().flat_map(|w| w.to_le_bytes()).collect();
                    return thread_states(&bytes[..(need as usize).min(bytes.len())]);
                }
                // STATUS_INFO_LENGTH_MISMATCH
                -1073741820 if need <= 64 << 20 => {
                    buf.resize((need as usize + 65536).div_ceil(8), 0)
                }
                _ => return Err(io::Error::other(format!("NTSTATUS {code:#x}"))),
            }
        }
        Err(io::ErrorKind::WouldBlock.into())
    }
    fn processes(&self) -> io::Result<Vec<Process>> {
        Ok(process_briefs()?
            .into_iter()
            .map(|(pid, p)| Process {
                pid,
                command: command(pid, &p.exe),
                shell: shell(pid, &p.exe),
                parent: p.parent,
                args: if p.exe.eq_ignore_ascii_case("node.exe") {
                    open(pid)
                        .ok()
                        .and_then(|h| command_line(h.raw()))
                        .map(|cmd| launcher_args(&cmd))
                        .unwrap_or_default()
                } else {
                    Vec::new()
                },
                image: p.exe,
            })
            .collect())
    }
    fn times(&self, pid: u32) -> io::Result<ProcessTimes> {
        let h = open(pid)?;
        let mut t = [const { Filetime { low: 0, high: 0 } }; 4];
        let [create, exit, kernel, user] = &mut t;
        if unsafe { GetProcessTimes(h.raw(), create, exit, kernel, user) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let [create, _, kernel, user] = t;
        Ok(ProcessTimes {
            creation: filetime(create),
            cpu: Some(crate::CpuTicks {
                user: filetime(user),
                system: filetime(kernel),
            }),
        })
    }
    fn working_set_bytes(&self, pid: u32) -> io::Result<u64> {
        memory(open(pid)?.raw())
            .map(|m| m.0)
            .ok_or_else(io::Error::last_os_error)
    }
    fn handle_count(&self, pid: u32) -> io::Result<u32> {
        let h = open(pid)?;
        let mut count = 0;
        if unsafe { GetProcessHandleCount(h.raw(), &mut count) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(count)
    }
    fn system_times(&self) -> io::Result<SystemTimes> {
        let mut t = [const { Filetime { low: 0, high: 0 } }; 3];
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
            2
        } else {
            23
        };
        let mut buf = vec![0u32; 1024];
        for _ in 0..3 {
            let mut bytes = (buf.len() * 4) as u32;
            let ptr = buf.as_mut_ptr().cast();
            // TCP_TABLE_OWNER_PID_ALL / UDP_TABLE_OWNER_PID
            let code = unsafe {
                match table {
                    Table::Tcp4 | Table::Tcp6 => {
                        GetExtendedTcpTable(ptr, &mut bytes, 0, family, 5, 0)
                    }
                    _ => GetExtendedUdpTable(ptr, &mut bytes, 0, family, 1, 0),
                }
            };
            match code {
                0 => return decode(table, &buf),
                122 if bytes <= 16 << 20 => buf.resize(bytes.div_ceil(4) as usize, 0),
                _ => return Err(io::Error::from_raw_os_error(code as i32)),
            }
        }
        Err(io::ErrorKind::WouldBlock.into())
    }
}

pub(crate) fn sample_agents(elapsed: Duration) -> io::Result<crate::Snapshot> {
    Ok(collect(&Source, 0, elapsed, unsafe {
        GetActiveProcessorCount(u16::MAX)
    })?
    .snapshot)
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
    fn thread_states_mark_ready_running_and_standby() {
        // Two made-up processes: pid 40 with a waiting (5) and a ready (1)
        // thread, pid 41 with one waiting thread.
        let first = PROCESS_THREADS + 2 * THREAD_SIZE;
        let mut buf = vec![0u8; first + PROCESS_THREADS + THREAD_SIZE];
        let put = |b: &mut [u8], at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
        put(&mut buf, 0, &(first as u32).to_le_bytes());
        put(&mut buf, 4, &2u32.to_le_bytes());
        put(&mut buf, PROCESS_PID, &40u64.to_le_bytes());
        put(
            &mut buf,
            PROCESS_THREADS + THREAD_STATE,
            &5u32.to_le_bytes(),
        );
        let t1 = PROCESS_THREADS + THREAD_SIZE + THREAD_STATE;
        put(&mut buf, t1, &1u32.to_le_bytes());
        put(&mut buf, first + 4, &1u32.to_le_bytes());
        put(&mut buf, first + PROCESS_PID, &41u64.to_le_bytes());
        let t2 = first + PROCESS_THREADS + THREAD_STATE;
        put(&mut buf, t2, &5u32.to_le_bytes());
        let states = thread_states(&buf).unwrap();
        assert_eq!(states[&40], (true, 2));
        assert_eq!(states[&41], (false, 1));
        for running in [2u32, 3, 7] {
            put(&mut buf, t2, &running.to_le_bytes());
            assert!(thread_states(&buf).unwrap()[&41].0);
        }
        assert!(thread_states(&buf[..first + 8]).is_err());
    }

    #[test]
    fn node_script_position() {
        assert_eq!(
            launcher_args(r#""Program Files\node.exe" -- "agent dir\cli.js" prompt"#),
            ["--", "agent dir\\cli.js"]
        );
        assert_eq!(launcher_args("node.exe --eval something"), ["--eval"]);
        assert!(launcher_args("node.exe \"unfinished").is_empty());
    }

    #[test]
    fn launcher_args_stops_at_first_non_separator_argument() {
        assert_eq!(
            launcher_args("node.exe   --inspect=9229 app.js"),
            ["--inspect=9229"]
        );
        assert_eq!(launcher_args("node.exe -- app.js prompt"), ["--", "app.js"]);
        assert!(launcher_args("node.exe \"path with space\"bad").is_empty());
        assert!(launcher_args("node.exe \"folder\\\"").is_empty());
        assert!(launcher_args("   ").is_empty());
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
