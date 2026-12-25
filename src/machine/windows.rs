// SPDX-License-Identifier: BSD-3-Clause
//! The counters of Windows, by system calls that any user may make.
#![allow(unsafe_code)]
use super::load::{AdapterCount, DiskCount, MemoryNow, Program, Sample};
use super::work::{Known, Role, name_agents};
use crate::run::system::{self, Listed, word};
use std::{
    collections::BTreeMap,
    ffi::c_void,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::INVALID_HANDLE_VALUE,
    NetworkManagement::{
        IpHelper::{
            FreeMibTable, GetIfTable2, GetTcpStatisticsEx2, MIB_IF_ROW2, MIB_IF_TABLE2,
            MIB_TCPSTATS2,
        },
        Ndis::IfOperStatusUp,
    },
    Networking::WinSock::{AF_INET, AF_INET6},
    Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
    System::{
        IO::DeviceIoControl,
        Ioctl::{
            DEVICE_SEEK_PENALTY_DESCRIPTOR, DISK_PERFORMANCE, IOCTL_DISK_PERFORMANCE,
            IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_PROPERTY_QUERY, StorageDeviceSeekPenaltyProperty,
        },
    },
};

/// Disks are asked for by number; gaps are common where one was taken out.
const DISKS: u32 = 32;
const PAGE: u64 = 4096;

#[derive(Default)]
pub struct Source {
    known: Known,
    /// Whether a disk is solid state; it does not change.
    kinds: BTreeMap<u32, Option<bool>>,
}

/// SystemPerformanceInformation: pages promised and their limit, and pages
/// written to the page file and read from disk. The system counts the last
/// two in 32 bits.
fn memory(buf: &[u8]) -> io::Result<MemoryNow> {
    let pages = |at| Ok::<_, io::Error>(word(buf, at, 4)? * PAGE);
    let (promised, limit) = (pages(48)?, pages(52)?);
    Ok(MemoryNow {
        promised: Some(promised),
        limit: Some(limit),
        fill: (limit > 0).then(|| promised as f64 / limit as f64),
        paged_out: Some(pages(96)?),
        paged_in: Some(pages(80)?),
        ..Default::default()
    })
}

fn device(number: u32) -> Option<OwnedHandle> {
    opened(&format!(r"\\.\PhysicalDrive{number}"))
}

pub(super) fn opened(path: &str) -> Option<OwnedHandle> {
    let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
    // No access is asked for: that needs no rights and wakes no disk.
    // SAFETY: the path ends with 0 and outlives the call.
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        )
    };
    // SAFETY: the handle is new, valid and nobody else's.
    (handle != INVALID_HANDLE_VALUE).then(|| unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// Ask a device; `T` is the structure of the answer, plain numbers all.
pub(super) fn ask<T: Default>(device: &OwnedHandle, code: u32, question: &[u8]) -> Option<T> {
    let mut answer = T::default();
    let mut got = 0;
    // SAFETY: both buffers outlive the call, which writes at most the given
    // size.
    let done = unsafe {
        DeviceIoControl(
            device.as_raw_handle(),
            code,
            question.as_ptr().cast(),
            question.len() as u32,
            ptr::from_mut(&mut answer).cast(),
            size_of::<T>() as u32,
            &mut got,
            ptr::null_mut(),
        )
    };
    (done != 0 && got as usize >= size_of::<T>().min(9)).then_some(answer)
}

pub(super) fn solid(device: &OwnedHandle) -> Option<bool> {
    let mut question = [0; size_of::<STORAGE_PROPERTY_QUERY>()];
    question[..4].copy_from_slice(&StorageDeviceSeekPenaltyProperty.to_le_bytes());
    // Plain numbers in place of a `bool` that the system fills in.
    let answer: [u8; size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>()] =
        ask(device, IOCTL_STORAGE_QUERY_PROPERTY, &question)?;
    Some(answer[8] == 0)
}

fn disk(name: String, solid: Option<bool>, p: &DISK_PERFORMANCE) -> DiskCount {
    let time = |ticks: i64| Duration::from_nanos(ticks.max(0) as u64 * 100);
    DiskCount {
        name,
        solid,
        // Busy is what is left of the time it was asked at.
        busy: Some(time(p.QueryTime.saturating_sub(p.IdleTime))),
        waited: time(p.ReadTime.saturating_add(p.WriteTime)),
        requests: u64::from(p.ReadCount) + u64::from(p.WriteCount),
        read: p.BytesRead.max(0) as u64,
        written: p.BytesWritten.max(0) as u64,
    }
}

/// None for what is no adapter of the computer's own, such as the filters
/// and switches that count the same bytes once more.
fn adapter(row: &MIB_IF_ROW2) -> Option<AdapterCount> {
    const HARDWARE: u8 = 1;
    if row.InterfaceAndOperStatusFlags._bitfield & HARDWARE == 0 {
        return None;
    }
    let end = row.Alias.iter().position(|c| *c == 0);
    let speed = row.TransmitLinkSpeed.max(row.ReceiveLinkSpeed);
    // All bits set stands for unknown.
    let known = speed > 0 && speed != u64::MAX;
    Some(AdapterCount {
        name: String::from_utf16_lossy(&row.Alias[..end.unwrap_or(row.Alias.len())]),
        up: row.OperStatus == IfOperStatusUp,
        speed: known.then_some(speed as f64),
        received: row.InOctets,
        sent: row.OutOctets,
    })
}

fn adapters() -> io::Result<Vec<AdapterCount>> {
    let mut table: *mut MIB_IF_TABLE2 = ptr::null_mut();
    // SAFETY: the call makes the table, which is given back below.
    let code = unsafe { GetIfTable2(&mut table) };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    // SAFETY: the table holds as many rows as it says.
    let rows = unsafe {
        let first = ptr::addr_of!((*table).Table).cast::<MIB_IF_ROW2>();
        std::slice::from_raw_parts(first, (*table).NumEntries as usize)
    };
    let found = rows.iter().filter_map(adapter).collect();
    // SAFETY: nothing borrows from the table any more.
    unsafe { FreeMibTable(table.cast::<c_void>()) };
    Ok(found)
}

fn segments() -> Option<(u64, u64)> {
    let mut sum = (0, 0);
    for family in [AF_INET, AF_INET6] {
        let mut s = MIB_TCPSTATS2::default();
        // SAFETY: the structure outlives the call.
        if unsafe { GetTcpStatisticsEx2(&mut s, family.into()) } != 0 {
            return None;
        }
        sum.0 += s.dw64OutSegs;
        sum.1 += u64::from(s.dwRetransSegs);
    }
    Some(sum)
}

fn program(p: &Listed, role: Role) -> Program {
    Program {
        parent: Some(p.parent),
        start: p.start,
        cpu: Some(p.cpu),
        memory: Some(p.memory),
        promised: Some(p.promised),
        moved: Some(p.moved),
        waiting: Some(p.waiting),
        role,
    }
}

impl Source {
    /// Read all counters. What fails is named in `missing`.
    pub fn sample(&mut self, sample: &mut Sample) {
        use crate::live::Machine;
        let os = crate::run::Os;
        sample.host = os.host();
        sample.hz = os.hz();
        if sample.host.total.is_none() {
            sample.miss("processor", "Windows did not give the processor times");
        }
        match system::information(2).and_then(|(buf, _)| memory(&buf)) {
            Ok(m) => sample.memory = m,
            Err(e) => sample.miss("memory promised", e),
        }
        if let Some((used, total)) = system::physical() {
            sample.memory.used = Some(used);
            sample.memory.total = Some(total);
        } else {
            sample.miss("memory in use", "Windows did not give it");
        }
        for number in 0..DISKS {
            let Some(device) = device(number) else {
                self.kinds.remove(&number);
                continue;
            };
            let kind = self.kinds.entry(number).or_insert_with(|| solid(&device));
            let name = format!("disk {number}");
            match ask::<DISK_PERFORMANCE>(&device, IOCTL_DISK_PERFORMANCE, &[]) {
                Some(p) => sample.disks.push(disk(name, *kind, &p)),
                None => sample.miss("one disk", format!("{name} keeps no counters")),
            }
        }
        if sample.disks.is_empty() {
            sample.miss("disks", "Windows gave the counters of none");
        }
        match adapters() {
            Ok(found) if found.is_empty() => sample.miss("network", "there is no adapter"),
            Ok(found) => sample.adapters = found,
            Err(e) => sample.miss("network", e),
        }
        sample.segments = segments();
        sample.miss("pressure", "only Linux measures how long work waited");
        let list = match system::living() {
            Ok(list) => list,
            Err(e) => return sample.miss("programs", e),
        };
        sample.waiting = Some(list.values().map(|p| p.waiting).sum());
        let guest = |p: &Listed| p.name.to_ascii_lowercase().starts_with("vmmem");
        let guests = list.values().any(guest);
        for (pid, p) in list {
            let read = || system::read_command(pid, &p.name);
            let image = || p.name.clone();
            let role = self
                .known
                .role(pid, p.start, Some(p.parent), &p.name, image, read);
            sample.programs.insert(pid, program(&p, role));
        }
        let here = |pid| sample.programs.contains_key(&pid);
        let agents = self.known.agents(here).clone();
        name_agents(&agents, sample);
        if guests {
            sample.miss(
                "whose work runs inside WSL",
                "Windows shows it as one program, which counts as another; an Aeon in there tells",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promised_memory_and_paging_come_in_pages() {
        let mut buf = vec![0; 340];
        for (at, pages) in [(48, 90_u32), (52, 100), (80, 3), (96, 2), (104, 50)] {
            buf[at..at + 4].copy_from_slice(&pages.to_le_bytes());
        }
        let m = memory(&buf).unwrap();
        assert_eq!((m.promised, m.limit), (Some(90 * 4096), Some(100 * 4096)));
        assert_eq!(m.fill, Some(0.9));
        assert_eq!((m.paged_in, m.paged_out), (Some(3 * 4096), Some(2 * 4096)));
        assert!(memory(&buf[..60]).is_err());
    }

    #[test]
    fn a_disk_is_busy_when_it_is_not_idle() {
        let p = DISK_PERFORMANCE {
            BytesRead: 10,
            BytesWritten: 20,
            ReadTime: 30_000_000,
            WriteTime: 10_000_000,
            IdleTime: 60_000_000,
            ReadCount: 3,
            WriteCount: 4,
            QueryTime: 100_000_000,
            ..Default::default()
        };
        let d = disk("disk 0".into(), Some(true), &p);
        assert_eq!(d.busy, Some(Duration::from_secs(4)));
        assert_eq!(d.waited, Duration::from_secs(4));
        assert_eq!((d.requests, d.read, d.written), (7, 10, 20));
    }

    #[test]
    fn only_adapters_of_the_computer_count() {
        let mut row = MIB_IF_ROW2 {
            OperStatus: IfOperStatusUp,
            ReceiveLinkSpeed: 1000,
            InOctets: 5,
            OutOctets: 6,
            ..Default::default()
        };
        row.Alias[..2].copy_from_slice(&[b'E'.into(), b'n'.into()]);
        assert!(adapter(&row).is_none(), "a filter above one");
        row.InterfaceAndOperStatusFlags._bitfield = 1;
        let a = adapter(&row).unwrap();
        assert_eq!((a.name.as_str(), a.up), ("En", true));
        assert_eq!((a.speed, a.received, a.sent), (Some(1000.), 5, 6));
        row.ReceiveLinkSpeed = u64::MAX;
        row.OperStatus = 2;
        let a = adapter(&row).unwrap();
        assert_eq!((a.speed, a.up), (None, false));
    }
}
