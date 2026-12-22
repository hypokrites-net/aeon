// SPDX-License-Identifier: BSD-3-Clause
//! One private datagram per event. Paths can contain tabs and newlines.
use super::{Collector, Event, Loss, Observation, Record, Transfer, io};
const LIMIT: usize = 320;

// Exit 1 covers both BPF setup failure and ring buffer loss. Only a
// delivered event proves setup succeeded with the current helper protocol.
fn exited(code: Option<i32>, received: bool) -> io::Error {
    if code == Some(1) && !received {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "Linux helper failed before first event (unsupported kernel, missing BPF privileges or event loss), continuing /proc",
        )
    } else {
        io::Error::other("Linux helper exited, continuing /proc")
    }
}

pub(super) fn decode(packet: &[u8]) -> io::Result<Record> {
    if packet == b"no-cap-bpf" {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "CAP_BPF unavailable, continuing /proc",
        ));
    }
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "invalid Linux helper packet");
    if packet.len() > LIMIT || packet.contains(&0) {
        return Err(bad());
    }
    let mut parts = packet.splitn(3, |b| *b == b'\t');
    let first = parts.next().ok_or_else(bad)?;
    let kind = parts.next().ok_or_else(bad)?;
    let data = parts
        .next()
        .filter(|d| !d.is_empty() && d.len() <= 255)
        .ok_or_else(bad)?;
    let number = |bytes| {
        std::str::from_utf8(bytes)
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(bad)
    };
    if first == b"loss" {
        return Ok(Record::Loss(Loss {
            dropped_events: number(kind)?,
            lost_buffers: number(data)?,
        }));
    }
    let pid = u32::try_from(number(first)?)
        .ok()
        .filter(|p| !matches!(*p, 0 | u32::MAX))
        .ok_or_else(bad)?;
    if kind == b"fork" {
        let parent = u32::try_from(number(data)?).map_err(|_| bad())?;
        return Ok(Record::Fork { pid, parent });
    }
    if matches!(kind, b"send" | b"receive") {
        let mut fields = data.splitn(3, |b| *b == b'\t');
        let proto = match fields.next() {
            Some(b"tcp") => "tcp",
            Some(b"udp") => "udp",
            _ => return Err(bad()),
        };
        let remote = std::str::from_utf8(fields.next().ok_or_else(bad)?)
            .ok()
            .and_then(|s| s.parse::<std::net::SocketAddr>().ok())
            .ok_or_else(bad)?;
        let bytes = number(fields.next().ok_or_else(bad)?)?;
        if bytes == 0 {
            return Err(bad());
        }
        return Ok(Record::Transfer(Transfer {
            pid,
            proto,
            remote: remote.to_string(),
            sending: kind == b"send",
            bytes,
        }));
    }
    let value = String::from_utf8_lossy(data).into_owned();
    Ok(Record::Event(match kind {
        b"exec" | b"exit" if data.len() <= 15 => Event::Process {
            pid,
            exiting: kind == b"exit",
            comm: value,
        },
        b"open" | b"write" => Event::File {
            pid,
            op: String::from_utf8_lossy(kind).into_owned(),
            path: value,
        },
        b"tcp" | b"udp" => Event::Net {
            pid,
            proto: String::from_utf8_lossy(kind).into_owned(),
            remote: value
                .parse::<std::net::SocketAddr>()
                .map_err(|_| bad())?
                .to_string(),
        },
        _ => return Err(bad()),
    }))
}

#[cfg(target_os = "linux")]
pub(super) use client::Native;

#[cfg(target_os = "linux")]
mod client {
    use super::*;
    use std::{
        os::{fd::OwnedFd, unix::net::UnixDatagram},
        process::{Child, Command, Stdio},
    };

    #[derive(Default)]
    pub struct Native {
        connection: Option<(UnixDatagram, Child)>,
        received: bool,
    }
    impl Collector for Native {
        fn start(&mut self, tree: &Observation) -> io::Result<()> {
            let root = tree
                .processes
                .iter()
                .find(|p| p.ppid == std::process::id() && p.pid > 0)
                .ok_or_else(|| io::Error::other("no live run root"))?;
            let (rx, tx) = UnixDatagram::pair()?;
            rx.set_nonblocking(true)?;
            let child = Command::new("/usr/libexec/aeon-deep")
                .env_clear()
                .arg(root.pid.to_string())
                .stdin(Stdio::piped())
                .stdout(Stdio::from(OwnedFd::from(tx)))
                .spawn()
                .map_err(|e| {
                    io::Error::new(
                        e.kind(),
                        format!("Linux helper unavailable ({e}), continuing /proc"),
                    )
                })?;
            self.connection = Some((rx, child));
            Ok(())
        }
        fn poll(&mut self, tree: &Observation) -> io::Result<Option<Event>> {
            self.poll_record(tree)?.map(Record::into_event).transpose()
        }
        fn poll_record(&mut self, _: &Observation) -> io::Result<Option<Record>> {
            let (rx, child) = self
                .connection
                .as_mut()
                .ok_or(io::ErrorKind::NotConnected)?;
            let mut packet = [0; LIMIT + 1];
            let n = match rx.recv(&mut packet) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    let Some(status) = child.try_wait()? else {
                        return Ok(None);
                    };
                    // A denial packet can race the first receive.
                    match rx.recv(&mut packet) {
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            return Err(exited(status.code(), self.received));
                        }
                        result => result?,
                    }
                }
                Err(e) => return Err(e),
            };
            self.received = true;
            decode(&packet[..n]).map(Some)
        }
        fn stop(&mut self) {
            if let Some((_, mut child)) = self.connection.take() {
                drop(child.stdin.take());
                let _ = std::thread::Builder::new().spawn(move || {
                    let _ = child.wait();
                });
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::run::{EventCollector, ExtensionEvent, ObservedProc, deep::Session};
    pub(in crate::run::deep) struct Recording(pub(in crate::run::deep) std::str::Lines<'static>);
    impl Collector for Recording {
        fn start(&mut self, _: &Observation) -> io::Result<()> {
            Ok(())
        }
        fn poll(&mut self, tree: &Observation) -> io::Result<Option<Event>> {
            self.poll_record(tree)?.map(Record::into_event).transpose()
        }
        fn poll_record(&mut self, _: &Observation) -> io::Result<Option<Record>> {
            self.0
                .next()
                .filter(|s| !s.is_empty())
                .map(|line| decode(line.as_bytes()))
                .transpose()
        }
        fn stop(&mut self) {}
    }
    #[test]
    fn replay_linux_samples() {
        let mut session = Session::new(Recording(
            include_str!("../../../tests/fixtures/deep/linux.events").lines(),
        ));
        let mut tree = Observation {
            run_id: "r".into(),
            processes: vec![ObservedProc {
                pid: 42,
                ppid: 1,
                command: "sh".into(),
            }],
        };
        let events = session.poll(&tree);
        assert_eq!(events[0].kind, "kernel_exec");
        assert_eq!(
            events[1..],
            [
                ExtensionEvent::file_event(42, "open", "src/main.rs"),
                ExtensionEvent::file_event(42, "write", "main.rs"),
                ExtensionEvent::net_event(42, "tcp", "192.0.2.1:443"),
                ExtensionEvent::net_event(42, "udp", "[2001:db8::2]:53")
            ]
        );
        tree.processes.clear();
        let exits = session.poll(&tree);
        assert_eq!(exits.len(), 1);
        assert_eq!(exits[0].kind, "kernel_exit");
        assert!(session.poll(&tree).is_empty());
    }
    #[test]
    fn exit_revokes_pid_even_when_the_sampler_still_lists_it() {
        let mut session = Session::new(Recording(
            "42\twrite\ta.rs\n42\texit\tsh\n42\twrite\tforeign.rs\n\n42\ttcp\t192.0.2.1:80\n"
                .lines(),
        ));
        let events = session.poll(&super::super::tests::tree());
        assert_eq!(
            events
                .iter()
                .map(|event| event.kind.as_str())
                .collect::<Vec<_>>(),
            ["file", "kernel_exit"]
        );
        assert!(session.poll(&super::super::tests::tree()).is_empty());
    }

    #[test]
    fn accepts_recorded_lifecycle_transfer_and_loss_packets() {
        for packet in [
            "43\tfork\t42",
            "43\tsend\ttcp\t192.0.2.1:80\t128",
            "loss\t5\t2",
        ] {
            assert!(decode(packet.as_bytes()).is_ok(), "{packet}");
        }
        for packet in [
            "43\tsend\ttcp\t192.0.2.1:80\t0",
            "43\tsend\ttcp\t192.0.2.1:80\t128\textra",
            "loss\t5\t",
        ] {
            assert_eq!(
                decode(packet.as_bytes()).unwrap_err().kind(),
                io::ErrorKind::InvalidData,
                "{packet}"
            );
        }
    }

    #[test]
    fn early_setup_failure_differs_from_loss_after_data() {
        let error = exited(Some(1), false);
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert!(error.to_string().contains("unsupported kernel"));
        assert_eq!(exited(Some(1), true).kind(), io::ErrorKind::Other);
        assert_eq!(exited(None, false).kind(), io::ErrorKind::Other);
    }
    #[test]
    fn capability_denial_stops_only_the_collector() {
        let recording =
            Recording(include_str!("../../../tests/fixtures/deep/linux.denied").lines());
        let tree = Observation {
            run_id: "r".into(),
            processes: vec![ObservedProc {
                pid: 42,
                ppid: 1,
                command: "sh".into(),
            }],
        };
        assert_eq!(
            Recording(recording.0.clone())
                .poll(&tree)
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        let mut session = Session::new(recording);
        let events = session.poll(&tree);
        assert_eq!(events[0].kind, "deep_state");
        assert_eq!(
            events[0].fields[0].1,
            crate::run::FieldValue::Str("refused".into())
        );
        assert!(session.client.is_none());
        assert!(session.poll(&tree).is_empty());
    }
    #[test]
    fn rejects_invalid_packets() {
        for line in include_str!("../../../tests/fixtures/deep/linux.invalid").lines() {
            assert!(decode(line.as_bytes()).is_err());
        }
    }

    #[test]
    fn rejects_embedded_nul_in_path() {
        assert_eq!(
            decode(b"42\topen\tsrc\0/main.rs").unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn rejects_256_byte_path() {
        let path = "é".repeat(128);
        let packet = format!("42\topen\t{path}");
        assert_eq!(
            decode(packet.as_bytes()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn accepts_255_byte_path_intact() {
        let path = format!("/{}", "é".repeat(127));
        let packet = format!("42\topen\t{path}");
        assert_eq!(
            decode(packet.as_bytes()).unwrap(),
            Record::Event(Event::File {
                pid: 42,
                op: "open".into(),
                path,
            })
        );
    }
}
