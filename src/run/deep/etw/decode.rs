// SPDX-License-Identifier: BSD-3-Clause
//! Manifest layouts for Microsoft-Windows-{Kernel-Process,Kernel-File,TCPIP}.
//! Only decode known versions. Never infer a writer from a file name alone.
use super::super::{
    Collector, EtwRecord, Loss, Observation, ProcessScope, Record, Replay, Transfer,
};
use super::Event;
use std::{
    collections::HashMap,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6},
};

pub(super) const PROCESS: u128 = 0x22fb2cd6_0e7b_422b_a0c7_2fad1fd0e716;
pub(super) const FILE: u128 = 0xedd08927_9cc4_4e65_b970_c2560fb5c289;
pub(super) const TCP: u128 = 0x2f07e2ee_15db_40f1_90ef_9d7ba282188a;
pub(super) const DNS: u128 = 0x1c95126e_7eea_49a9_a3fe_a378b03ddb4d;
const CLASSIC_TCP: u128 = 0x9a280ac0_c8e0_11d1_84e2_00c04fb998a2;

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

impl Decoder {
    pub(super) fn scope(&mut self, pids: Vec<u32>) {
        self.update_scope(pids);
    }

    fn update_scope(&mut self, pids: impl IntoIterator<Item = u32>) {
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

    fn transfer(&self, opcode: u16, version: u8, width: usize, data: &[u8]) -> Option<Transfer> {
        let (sending, address_len) = match (version, opcode) {
            (2, 10) => (true, 4),
            (2, 11) => (false, 4),
            (2, 26) => (true, 16),
            (2, 27) => (false, 16),
            _ => return None,
        };
        let port_offset = 8 + 2 * address_len;
        let send_timestamps = if sending { 8 } else { 0 };
        if !matches!(width, 4 | 8) || data.len() != port_offset + 8 + send_timestamps + width {
            return None;
        }
        let pid = word(data, 0)?;
        let bytes = u64::from(word(data, 4)?);
        if !self.scope.contains(pid) || bytes == 0 {
            return None;
        }
        let (addr_offset, port_offset) = if sending {
            (8, port_offset)
        } else {
            (8 + address_len, port_offset + 2)
        };
        let addr = &data[addr_offset..addr_offset + address_len];
        let ip = if address_len == 4 {
            IpAddr::from(<[u8; 4]>::try_from(addr).ok()?)
        } else {
            IpAddr::from(<[u8; 16]>::try_from(addr).ok()?)
        };
        let port = u16::from_be_bytes(data[port_offset..port_offset + 2].try_into().ok()?);
        Some(Transfer {
            pid,
            proto: "tcp",
            remote: SocketAddr::new(ip, port).to_string(),
            sending,
            bytes,
        })
    }
}

struct EtwReplay<I> {
    entries: I,
    decoder: Decoder,
    counters: Loss,
    new_sample: bool,
}

impl<'a, I: Iterator<Item = EtwRecord<'a>>> Replay<I> {
    /// Decode provider payloads and trace statistics from a recording.
    /// Neither construction nor polling opens a live ETW session.
    pub fn etw(entries: I) -> impl Collector {
        EtwReplay {
            entries,
            decoder: Decoder::default(),
            counters: Loss::default(),
            new_sample: true,
        }
    }
}

impl<'a, I: Iterator<Item = EtwRecord<'a>>> Collector for EtwReplay<I> {
    fn start(&mut self, _: &Observation) -> io::Result<()> {
        Ok(())
    }

    fn poll_record(&mut self, tree: &Observation) -> io::Result<Option<Record>> {
        if self.new_sample {
            self.decoder
                .update_scope(tree.processes.iter().map(|p| p.pid));
            self.new_sample = false;
        }
        let Some(entry) = self.entries.next() else {
            return Ok(None);
        };
        let record = match entry {
            EtwRecord::EndSample => {
                self.new_sample = true;
                return Ok(None);
            }
            EtwRecord::Loss {
                events_lost,
                realtime_buffers_lost,
            } => {
                let dropped_events = u64::from(events_lost);
                let lost_buffers = u64::from(realtime_buffers_lost);
                let decreasing =
                    || io::Error::new(io::ErrorKind::InvalidData, "ETW loss counter decreased");
                let delta = Loss {
                    dropped_events: dropped_events
                        .checked_sub(self.counters.dropped_events)
                        .ok_or_else(decreasing)?,
                    lost_buffers: lost_buffers
                        .checked_sub(self.counters.lost_buffers)
                        .ok_or_else(decreasing)?,
                };
                self.counters = Loss {
                    dropped_events,
                    lost_buffers,
                };
                if delta != Loss::default() {
                    self.decoder.paths.clear();
                    self.decoder.scope.children.clear();
                }
                Record::Loss(delta)
            }
            EtwRecord::Provider {
                provider: CLASSIC_TCP,
                id,
                version,
                width,
                data,
                ..
            } => self
                .decoder
                .transfer(id, version, width, data)
                .map_or(Record::Ignored, |transfer| {
                    Record::Attributed(transfer.action())
                }),
            EtwRecord::Provider {
                provider,
                id,
                version,
                pid,
                width,
                data,
            } => self
                .decoder
                .decode(provider, id, version, pid, width, data)
                .map_or(Record::Ignored, |event| Record::Attributed(event.action())),
        };
        Ok(Some(record))
    }

    fn stop(&mut self) {}
}
