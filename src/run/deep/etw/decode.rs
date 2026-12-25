// SPDX-License-Identifier: BSD-3-Clause
//! Manifest layouts for Microsoft-Windows-{Kernel-Process,Kernel-File,TCPIP}.
//! Only decode known versions. Never infer a writer from a file name alone.
use super::super::ProcessScope;
use super::Event;
use crate::observe::admin::Figure;
use std::{
    collections::HashMap,
    net::{Ipv4Addr, Ipv6Addr, SocketAddrV6},
};

pub(super) const PROCESS: u128 = 0x22fb2cd6_0e7b_422b_a0c7_2fad1fd0e716;
pub(super) const FILE: u128 = 0xedd08927_9cc4_4e65_b970_c2560fb5c289;
pub(super) const TCP: u128 = 0x2f07e2ee_15db_40f1_90ef_9d7ba282188a;
pub(super) const DNS: u128 = 0x1c95126e_7eea_49a9_a3fe_a378b03ddb4d;
pub(super) const NETWORK: u128 = 0x7dd42a49_5329_4832_8dfd_43d979153a88;
pub(super) const DISK: u128 = 0xc7bde69a_e1e0_4177_b6ef_283ad1525271;

#[derive(Default)]
pub(super) struct Decoder {
    scope: ProcessScope,
    paths: HashMap<u64, (u32, String)>,
}

fn word(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        data.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn remote(data: &[u8], width: usize) -> Option<String> {
    let local = word(data, width)? as usize;
    if !matches!(local, 16 | 28) {
        return None;
    }
    let pos = width + 4 + local;
    let len = word(data, pos)? as usize;
    if !matches!(len, 16 | 28) || data.len() != pos + 4 + len + 8 {
        return None;
    }
    let addr = &data[pos + 4..][..len];
    let port = u16::from_be_bytes([addr[2], addr[3]]);
    match (u16::from_le_bytes([addr[0], addr[1]]), len) {
        (2, 16) => Some(format!(
            "{}:{port}",
            Ipv4Addr::new(addr[4], addr[5], addr[6], addr[7])
        )),
        (23, 28) => {
            let ip: [u8; 16] = addr[8..24].try_into().ok()?;
            Some(SocketAddrV6::new(Ipv6Addr::from(ip), port, 0, word(addr, 24)?).to_string())
        }
        _ => None,
    }
}

/// What an event of the network's or the disks' bytes says.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Moved {
    /// So many bytes by this process.
    Bytes(u32, Figure, u64),
    /// Such an event in a layout nobody checked: no figure is better than
    /// a wrong one.
    Unknown(Figure),
}

/// Bytes a process moved, for admin mode. Kernel-Network names the process
/// and the size first in every send and receive (TCP and UDP, IPv4 and
/// IPv6). Kernel-Disk names the size third and the process only in the
/// header, so `pid` is the header's. Only the known layouts count: another
/// version or length is said to be unknown. None: no such event.
pub(super) fn bytes(
    provider: u128,
    id: u16,
    version: u8,
    pid: u32,
    width: usize,
    data: &[u8],
) -> Option<Moved> {
    let (figure, len) = match (provider, id) {
        // TCP names its start and end times when it has sent.
        (NETWORK, 10) => (Figure::Sent, 36),
        (NETWORK, 26) => (Figure::Sent, 60),
        (NETWORK, 42) => (Figure::Sent, 28),
        (NETWORK, 58) => (Figure::Sent, 52),
        (NETWORK, 11 | 43) => (Figure::Received, 28),
        (NETWORK, 27 | 59) => (Figure::Received, 52),
        (DISK, 10) => (Figure::Read, 32 + 2 * width),
        (DISK, 11) => (Figure::Written, 32 + 2 * width),
        _ => return None,
    };
    if version != 0 || data.len() != len || !matches!(width, 4 | 8) {
        return Some(Moved::Unknown(figure));
    }
    let (pid, size) = match provider {
        DISK => (pid, word(data, 8)?),
        _ => (word(data, 0)?, word(data, 4)?),
    };
    Some(Moved::Bytes(pid, figure, size.into()))
}

/// A system-wide event for the collector: no scope, every process.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum System {
    Start { pid: u32, parent: u32 },
    Exit(u32),
    Connect { pid: u32, remote: String },
}

/// Decode Kernel-Process start/stop, TCPIP connect and DNS-Client query
/// events for any process. Unknown versions decode to nothing.
pub(super) fn system(
    provider: u128,
    id: u16,
    version: u8,
    pid: u32,
    width: usize,
    data: &[u8],
) -> Option<System> {
    match (provider, id, version) {
        (PROCESS, 1, 0..=3) => Some(System::Start {
            pid: word(data, 0)?,
            parent: word(data, if version == 3 { 20 } else { 12 })?,
        }),
        (PROCESS, 2, 0..=2) => Some(System::Exit(word(data, 0)?)),
        (TCP, 1002, 0) => Some(System::Connect {
            pid,
            remote: remote(data, width)?,
        }),
        // DNS-Client 3006 (query started): QueryName is the first field.
        (DNS, 3006, 0) => {
            let units: Vec<u16> = data
                .as_chunks::<2>()
                .0
                .iter()
                .take(256)
                .map(|v| u16::from_le_bytes(*v))
                .take_while(|&u| u != 0)
                .collect();
            let name = String::from_utf16(&units).ok()?;
            (!name.is_empty() && units.len() < 256).then_some(System::Connect { pid, remote: name })
        }
        _ => None,
    }
}

impl ProcessScope {
    fn fork(&mut self, pid: u32, parent: u32) {
        if matches!(pid, 0 | u32::MAX) || pid == parent {
            return;
        }
        // A start replaces any previously tracked generation of this PID.
        self.exit(pid);
        if self.contains(parent) && self.children.len() < 4096 {
            self.retired.remove(&pid);
            self.children.insert(pid);
        }
    }
}

impl Decoder {
    pub(super) fn scope(&mut self, pids: Vec<u32>) {
        self.scope.update(pids);
        self.paths.retain(|_, (pid, _)| self.scope.contains(*pid));
    }

    pub(super) fn decode(
        &mut self,
        provider: u128,
        id: u16,
        version: u8,
        pid: u32,
        width: usize,
        data: &[u8],
    ) -> Option<Event> {
        if !matches!(width, 4 | 8) {
            return None;
        }
        match (provider, id, version) {
            (PROCESS, 1, 0..=3) | (PROCESS, 2, 0..=2) => {
                // The header can identify the creator instead of the child.
                let owner = word(data, 0)?;
                self.paths.retain(|_, (p, _)| *p != owner);
                if id == 2 {
                    self.scope.exit(owner);
                } else if let Some(parent) = word(data, if version == 3 { 20 } else { 12 }) {
                    self.scope.fork(owner, parent);
                }
                None
            }
            (FILE, 12 | 13 | 14 | 16, 0 | 1) => {
                // v0 has a pointer-sized ThreadId before FileObject. Write
                // also has an eight-byte ByteOffset before the IRP.
                let offset =
                    if id == 16 { 8 } else { 0 } + if version == 0 { 2 * width } else { width };
                let object = match width {
                    4 => word(data, offset)? as u64,
                    8 => u64::from_le_bytes(data.get(offset..offset + 8)?.try_into().ok()?),
                    _ => return None,
                };
                if id != 16 {
                    self.paths.remove(&object);
                }
                if object == 0 || !self.scope.contains(pid) {
                    return None;
                }
                let (op, path) = match id {
                    12 => {
                        let name =
                            data.get(offset + width + if version == 0 { 12 } else { 16 }..)?;
                        if name.len() > 8192 || !name.len().is_multiple_of(2) {
                            return None;
                        }
                        let mut units: Vec<_> = name
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|v| u16::from_le_bytes([v[0], v[1]]))
                            .collect();
                        if units.pop() != Some(0) || units.is_empty() || units.contains(&0) {
                            return None;
                        }
                        let path = String::from_utf16(&units).ok()?;
                        if self.paths.len() < 4096 {
                            self.paths.insert(object, (pid, path.clone()));
                        }
                        ("open", path)
                    }
                    16 => {
                        let (owner, path) = self.paths.get(&object)?;
                        if *owner != pid
                            || data.len() < offset + 2 * width + if version == 0 { 8 } else { 12 }
                        {
                            return None;
                        }
                        ("write", path.clone())
                    }
                    _ => return None,
                };
                Some(Event::File {
                    pid,
                    op: op.into(),
                    path,
                })
            }
            (TCP, 1002, 0) if self.scope.contains(pid) => Some(Event::Net {
                pid,
                proto: "tcp".into(),
                remote: remote(data, width)?,
            }),
            _ => None,
        }
    }
}
