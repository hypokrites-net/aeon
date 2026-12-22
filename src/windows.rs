// SPDX-License-Identifier: BSD-3-Clause
//! Windows baseline. The source supplies a bounded, coherent view of one poll.
use crate::{CpuTicks, HostSample, Pid, ProcessSample, Protocol, Snapshot, SocketRow, recognize};
use std::io;
use std::net::{IpAddr, SocketAddr, SocketAddrV6};
use std::time::Duration;

pub struct Process {
    pub pid: Pid,
    pub parent: Pid,
    pub image: String,
    /// Parsed arguments after argv[0], if accessible (only two are needed).
    pub args: Vec<String>,
    /// Full command data for candidate images (see `crate::candidate`).
    pub command: Option<crate::Command>,
    /// The same for a shell (`ProcessSample::shell`).
    pub shell: Option<crate::Command>,
}

/// All times are unsigned FILETIME values in 100 ns units.
#[derive(Clone, Copy)]
pub struct ProcessTimes {
    pub creation: u64,
    /// Both counters must be readable to contribute a CPU delta.
    pub cpu: Option<CpuTicks>,
}

#[derive(Clone, Copy)]
pub struct SystemTimes {
    pub idle: u64,
    pub kernel: u64,
    pub user: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Table {
    Tcp4,
    Tcp6,
    Udp4,
    Udp6,
}

/// Address octets in wire order. Port is the raw Windows DWORD.
#[derive(Clone, Copy)]
pub struct Endpoint {
    pub ip: IpAddr,
    pub scope: u32,
    pub port: u32,
}

impl Endpoint {
    fn decode(self) -> SocketAddr {
        let [high, low, ..] = self.port.to_le_bytes();
        let port = u16::from_be_bytes([high, low]);
        match self.ip {
            IpAddr::V4(_) => SocketAddr::new(self.ip, port),
            IpAddr::V6(ip) => SocketAddrV6::new(ip, port, 0, self.scope).into(),
        }
    }
}

#[derive(Clone, Copy)]
pub struct OwnerRow {
    pub pid: Pid,
    /// Optional evidence of a shared object. PID tables alone supply no ID.
    pub id: Option<u128>,
    pub local: Endpoint,
    /// TCP peer and state. UDP tables only report local binds.
    pub tcp: Option<(Endpoint, u32)>,
}

impl OwnerRow {
    fn decode(self, table: Table) -> Option<SocketRow> {
        let v6 = matches!(table, Table::Tcp6 | Table::Udp6);
        if self.local.ip.is_ipv6() != v6 {
            return None;
        }
        let (protocol, remote, state) = match (table, self.tcp) {
            (Table::Tcp4 | Table::Tcp6, Some((peer, state))) if peer.ip.is_ipv6() == v6 => {
                // MIB_TCP_STATE_LISTEN has no meaningful remote endpoint.
                (
                    Protocol::Tcp,
                    (state != 2).then(|| peer.decode()),
                    Some(state.to_string()),
                )
            }
            (Table::Udp4 | Table::Udp6, None) => (Protocol::Udp, None, None),
            _ => return None,
        };
        Some(SocketRow {
            id: self.id,
            protocol,
            local: self.local.decode(),
            remote,
            state,
        })
    }
}

/// Bound enumeration and metadata at the source. Bind per-process reads to
/// the snapshot lifetime and report denial, exit or truncation as errors.
pub trait WindowsSource {
    fn processes(&self) -> io::Result<Vec<Process>>;
    fn times(&self, pid: Pid) -> io::Result<ProcessTimes>;
    fn working_set_bytes(&self, pid: Pid) -> io::Result<u64>;
    fn handle_count(&self, pid: Pid) -> io::Result<u32>;
    fn system_times(&self) -> io::Result<SystemTimes>;
    fn owners(&self, table: Table) -> io::Result<Vec<OwnerRow>>;
    /// Per process: whether any thread is running, ready or standby, and
    /// its thread count. A source that cannot read thread states leaves it empty.
    fn runnable(&self) -> io::Result<std::collections::BTreeMap<Pid, (bool, u64)>> {
        Ok(Default::default())
    }
}

#[derive(Debug, Default)]
pub struct Collection {
    pub snapshot: Snapshot,
    /// Toolhelp PIDs without a verifiable creation time.
    pub skipped: Vec<Pid>,
}

/// A failed process listing is a gap. Reset the reducer before resuming.
pub fn collect(
    source: &dyn WindowsSource,
    boot: u128,
    monotonic: Duration,
    logical_cpus: u32,
) -> io::Result<Collection> {
    let processes = source.processes()?;
    let mut host = HostSample {
        logical_cpus,
        ..Default::default()
    };
    if let Ok(t) = source.system_times() {
        // GetSystemTimes includes idle time in kernel time.
        host.total = t.kernel.checked_add(t.user);
        host.non_idle = t
            .kernel
            .checked_sub(t.idle)
            .and_then(|k| k.checked_add(t.user));
    }
    let mut snapshot = Snapshot {
        boot,
        monotonic,
        process_ticks_per_second: 10_000_000,
        host,
        ..Default::default()
    };
    let runnable = source.runnable().unwrap_or_default();
    let mut skipped = Vec::new();
    for p in processes {
        if p.pid == 0 {
            continue;
        }
        let Ok(times) = source.times(p.pid) else {
            skipped.push(p.pid);
            continue;
        };
        let args: Vec<_> = p.args.iter().take(2).map(String::as_str).collect();
        snapshot.processes.insert(
            p.pid,
            ProcessSample {
                parent: Some(p.parent),
                start: times.creation,
                // Some programs are told apart only by their folder.
                entry: recognize(&p.image, &args)
                    .or_else(|| recognize(&p.command.as_ref()?.image, &args)),
                cpu: times.cpu,
                resident_bytes: source.working_set_bytes(p.pid).ok(),
                open_resources: source.handle_count(p.pid).ok().map(u64::from),
                command: p.command,
                shell: p.shell,
                runnable: runnable.get(&p.pid).map(|r| r.0),
                threads: runnable.get(&p.pid).map(|r| r.1),
                ..Default::default()
            },
        );
    }

    let mut complete = true;
    for table in [Table::Tcp4, Table::Tcp6, Table::Udp4, Table::Udp6] {
        let Ok(rows) = source.owners(table) else {
            complete = false;
            continue;
        };
        for row in rows {
            if let Some(process) = snapshot.processes.get_mut(&row.pid) {
                match row.decode(table) {
                    Some(socket) => process.sockets.get_or_insert_default().push(socket),
                    None => process.sockets_incomplete = true,
                }
            }
        }
    }
    snapshot.processes.retain(|&pid, process| {
        // PID-only owner rows are unsafe to attach across a lifetime change.
        if !source
            .times(pid)
            .is_ok_and(|end| end.creation == process.start)
        {
            skipped.push(pid);
            return false;
        }
        process.sockets_incomplete |= !complete;
        if !process.sockets_incomplete {
            process.sockets.get_or_insert_default();
        }
        true
    });
    Ok(Collection { snapshot, skipped })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn endpoint_decodes_windows_port_bytes_and_ipv6_scope() {
        let v4 = Endpoint {
            ip: IpAddr::V4(Ipv4Addr::new(192, 0, 2, 9)),
            scope: 0,
            port: 0x3412,
        };
        assert_eq!(v4.decode(), "192.0.2.9:4660".parse().unwrap());
        let v6 = Endpoint {
            ip: IpAddr::V6(Ipv6Addr::LOCALHOST),
            scope: 17,
            port: 0xffff,
        };
        assert_eq!(
            v6.decode(),
            SocketAddrV6::new(Ipv6Addr::LOCALHOST, 65535, 0, 17).into()
        );
        let zero = Endpoint { port: 0, ..v4 };
        assert_eq!(zero.decode().port(), 0);
    }

    #[test]
    fn owner_rows_require_matching_table_family_and_transport() {
        let endpoint = Endpoint {
            ip: IpAddr::V4(Ipv4Addr::new(203, 0, 113, 4)),
            scope: 0,
            port: 0x401f,
        };
        let peer = Endpoint {
            ip: IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7)),
            scope: 0,
            port: 0xbb01,
        };
        let tcp = OwnerRow {
            pid: 42,
            id: Some(123),
            local: endpoint,
            tcp: Some((peer, 2)),
        };
        let row = tcp.decode(Table::Tcp4).unwrap();
        assert_eq!(row.id, Some(123));
        assert_eq!(row.local.port(), 8000);
        assert_eq!(row.remote, None);
        assert_eq!(row.state.as_deref(), Some("2"));
        assert!(tcp.decode(Table::Udp4).is_none());
        assert!(tcp.decode(Table::Tcp6).is_none());
        let udp = OwnerRow { tcp: None, ..tcp };
        assert_eq!(udp.decode(Table::Udp4).unwrap().protocol, Protocol::Udp);
        assert!(udp.decode(Table::Tcp4).is_none());
        let wrong_peer = OwnerRow {
            tcp: Some((
                Endpoint {
                    ip: IpAddr::V6(Ipv6Addr::LOCALHOST),
                    ..peer
                },
                5,
            )),
            ..tcp
        };
        assert!(wrong_peer.decode(Table::Tcp4).is_none());
    }
}
