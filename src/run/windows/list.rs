// SPDX-License-Identifier: BSD-3-Clause
//! Windows' own list of all processes. One call gives them all with their
//! figures, those of other users too, and no process is opened for it.
use crate::CpuTicks;
use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use windows_sys::Wdk::System::SystemInformation::{
    NtQuerySystemInformation, SystemProcessInformation,
};
use windows_sys::Win32::Foundation::STATUS_INFO_LENGTH_MISMATCH;

/// One process as the system lists it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Listed {
    pub parent: u32,
    pub name: String,
    /// FILETIME ticks, as the processor times are.
    pub start: u64,
    pub cpu: CpuTicks,
    /// The working set, in bytes.
    pub memory: u64,
    /// The memory it was promised, in bytes.
    pub promised: u64,
    /// Bytes read and written.
    pub moved: (u64, u64),
    pub handles: u32,
    /// Without a thread it has ended and only a handle keeps its number.
    pub threads: u64,
    /// Threads that could run and have no core.
    pub waiting: u64,
    /// Whether a thread runs or could run.
    pub runnable: bool,
    /// Whether every thread waits because it was suspended.
    pub suspended: bool,
}

/// All processes by number, those that ended too while a handle is left.
pub(super) fn all() -> io::Result<BTreeMap<u32, Listed>> {
    let (buf, base) = information(SystemProcessInformation)?;
    parsed(&buf, base)
}

/// The processes that have not ended.
pub(crate) fn living() -> io::Result<BTreeMap<u32, Listed>> {
    let mut procs = all()?;
    procs.retain(|_, p| p.threads != 0);
    Ok(procs)
}

/// One class of the system's own information, and the address it had: texts
/// in it are told by theirs.
pub(crate) fn information(class: i32) -> io::Result<(Vec<u8>, u64)> {
    // As much as the last list needed: a call that fails costs as much.
    static LAST: AtomicUsize = AtomicUsize::new(1 << 16);
    let list = class == SystemProcessInformation;
    let mut buf = vec![
        0u64;
        if list {
            LAST.load(Ordering::Relaxed)
        } else {
            1 << 9
        }
    ];
    for _ in 0..4 {
        let mut need = 0u32;
        let len = u32::try_from(buf.len() * 8).map_err(io::Error::other)?;
        let code =
            unsafe { NtQuerySystemInformation(class, buf.as_mut_ptr().cast(), len, &mut need) };
        match code {
            0 => {
                if list {
                    LAST.store(buf.len(), Ordering::Relaxed);
                }
                let need = (need as usize).min(buf.len() * 8);
                // Plain bytes of the buffer's own, initialized length.
                let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast(), need) };
                return Ok((bytes.to_vec(), buf.as_ptr() as u64));
            }
            STATUS_INFO_LENGTH_MISMATCH if need <= 64 << 20 => {
                buf.resize((need as usize + 65536).div_ceil(8), 0)
            }
            _ => return Err(io::Error::other(format!("NTSTATUS {code:#x}"))),
        }
    }
    Err(io::ErrorKind::WouldBlock.into())
}

/// A number of `n` bytes at a place of a buffer that the system filled.
pub(crate) fn word(buf: &[u8], at: usize, n: usize) -> io::Result<u64> {
    let bytes = at.checked_add(n).and_then(|end| buf.get(at..end));
    let bytes = bytes.ok_or(io::ErrorKind::InvalidData)?;
    let mut all = [0; 8];
    all[..n].copy_from_slice(bytes);
    Ok(u64::from_le_bytes(all))
}

/// SYSTEM_PROCESS_INFORMATION, each with its SYSTEM_THREAD_INFORMATION, as
/// 64-bit Windows lays them out.
fn parsed(buf: &[u8], base: u64) -> io::Result<BTreeMap<u32, Listed>> {
    let mut procs = BTreeMap::new();
    let mut at = 0;
    loop {
        let long = |place| word(buf, at + place, 8);
        let next = word(buf, at, 4)? as usize;
        let threads = word(buf, at + 4, 4)?;
        let length = word(buf, at + 0x38, 2)? as usize;
        let text = long(0x40)?.wrapping_sub(base) as usize;
        let text = buf.get(text..text.wrapping_add(length)).unwrap_or(&[]);
        let units = text.as_chunks::<2>().0.iter();
        let name: Vec<_> = units.map(|b| u16::from_le_bytes(*b)).collect();
        let mut p = Listed {
            parent: long(0x58)? as u32,
            name: String::from_utf16_lossy(&name),
            start: long(0x20)?,
            cpu: CpuTicks {
                user: long(0x28)?,
                system: long(0x30)?,
            },
            memory: long(0x90)?,
            promised: long(0xc8)?,
            moved: (long(0xe8)?, long(0xf0)?),
            handles: word(buf, at + 0x60, 4)? as u32,
            threads,
            suspended: true,
            ..Default::default()
        };
        for i in 0..threads as usize {
            let state = at + 0x100 + i * 0x50 + 0x44;
            let why = word(buf, state + 4, 4)?;
            let state = word(buf, state, 4)?;
            // Ready and DeferredReady wait for a core; Running and Standby
            // have one.
            p.waiting += u64::from(matches!(state, 1 | 7));
            p.runnable |= matches!(state, 1 | 2 | 3 | 7);
            // Waiting, for the reason Suspended or WrSuspended.
            p.suspended &= state == 5 && matches!(why, 5 | 12);
        }
        // Number 0 is the time nobody used.
        let pid = long(0x50)? as u32;
        if pid != 0 {
            procs.insert(pid, p);
        }
        if next == 0 {
            return Ok(procs);
        }
        at += next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One entry of the list: its fields by place and length, and the state
    /// of each thread with what it waits for.
    fn entry(fields: &[(usize, usize, u64)], threads: &[(u32, u32)]) -> Vec<u8> {
        let mut buf = vec![0; 0x100 + threads.len() * 0x50];
        for &(at, n, value) in fields {
            buf[at..at + n].copy_from_slice(&value.to_le_bytes()[..n]);
        }
        buf[4..8].copy_from_slice(&(threads.len() as u32).to_le_bytes());
        for (i, (state, why)) in threads.iter().enumerate() {
            let at = 0x100 + i * 0x50 + 0x44;
            buf[at..at + 4].copy_from_slice(&state.to_le_bytes());
            buf[at + 4..at + 8].copy_from_slice(&why.to_le_bytes());
        }
        buf
    }

    #[test]
    fn the_list_gives_every_figure_of_a_process() {
        let fields = [
            (0x20, 8, 77),
            (0x28, 8, 5),
            (0x30, 8, 6),
            (0x50, 8, 42),
            (0x58, 8, 7),
            (0x60, 4, 9),
            (0x90, 8, 1000),
            (0xc8, 8, 2000),
            (0xe8, 8, 30),
            (0xf0, 8, 40),
        ];
        // Ready, running twice, waiting, deferred ready.
        let mut buf = entry(&fields, &[(1, 0), (2, 0), (2, 0), (5, 6), (7, 0)]);
        let first = buf.len();
        buf[..4].copy_from_slice(&(first as u32).to_le_bytes());
        // One that ended, and the time nobody used.
        let ended = entry(&[(0, 4, 0x100), (0x50, 8, 43)], &[]);
        buf.extend(ended);
        buf.extend(entry(&[(0x50, 8, 0), (0x28, 8, 9)], &[(2, 0)]));
        // The name stands behind the list and is told by its address.
        let base = 0x10_0000;
        let name = base + buf.len() as u64;
        buf.extend("a.exe".encode_utf16().flat_map(u16::to_le_bytes));
        buf[0x38..0x3a].copy_from_slice(&10_u16.to_le_bytes());
        buf[0x40..0x48].copy_from_slice(&name.to_le_bytes());
        let all = parsed(&buf, base).unwrap();
        assert_eq!(all.keys().collect::<Vec<_>>(), [&42, &43]);
        assert_eq!(all[&43].threads, 0);
        let p = &all[&42];
        assert_eq!((p.name.as_str(), p.parent, p.start), ("a.exe", 7, 77));
        assert_eq!((p.cpu.user, p.cpu.system, p.handles), (5, 6, 9));
        assert_eq!((p.memory, p.promised, p.moved), (1000, 2000, (30, 40)));
        assert_eq!((p.threads, p.waiting, p.runnable), (5, 2, true));
        for cut in [0, 0x60, 0xf4, first - 1] {
            assert!(parsed(&buf[..cut], base).is_err(), "{cut}");
        }
    }

    #[test]
    fn the_states_of_its_threads_tell_whether_a_process_may_run() {
        let states = |threads: &[(u32, u32)]| {
            let p = parsed(&entry(&[(0x50, 8, 40)], threads), 0).unwrap();
            (p[&40].runnable, p[&40].waiting, p[&40].suspended)
        };
        assert_eq!(states(&[(5, 5), (5, 12)]), (false, 0, true));
        assert_eq!(states(&[(5, 5), (5, 6)]), (false, 0, false));
        assert_eq!(states(&[(5, 5), (1, 5)]), (true, 1, false));
        assert_eq!(states(&[(7, 0)]), (true, 1, false));
        for running in [2, 3] {
            assert_eq!(states(&[(5, 6), (running, 0)]), (true, 0, false));
        }
    }

    /// The system's own process, which may not be opened, is told as well.
    #[test]
    fn this_process_is_listed_as_the_other_calls_see_it() {
        let own = std::process::id();
        let all = living().unwrap();
        assert_eq!(Some(all[&own].start), crate::run::windows::started(own));
        let exe = std::env::current_exe().unwrap();
        assert_eq!(all[&own].name, exe.file_name().unwrap().to_string_lossy());
        assert!(all[&own].memory > 1 << 20 && all[&own].handles > 0);
        assert!(all[&own].runnable && !all[&own].suspended);
        assert!(all[&4].start > 0);
    }
}
