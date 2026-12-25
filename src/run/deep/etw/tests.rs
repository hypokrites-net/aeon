// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use crate::run::{EventCollector, ExtensionEvent, ObservedProc, deep::Session};
use decode::Decoder;
use windows_sys::{
    Win32::System::Diagnostics::Etw::{EVENT_DESCRIPTOR, EVENT_HEADER},
    core::GUID,
};

const TRACE: &str = include_str!("../../../../tests/fixtures/deep/windows.etw");

#[test]
fn child_can_write_before_the_scope_update() {
    let mut decoder = Decoder::default();
    decoder.scope(vec![42]);
    // Child PID, creation time, parent PID, session ID, empty image name.
    let child = [43_u32, 1, 0, 42, 0, 0].map(u32::to_le_bytes).concat();
    decoder.decode(decode::PROCESS, 1, 0, 7, 8, &child);
    let open = fixture_payload(TRACE.lines().nth(3).unwrap());
    let write = fixture_payload(TRACE.lines().nth(4).unwrap());
    assert_eq!(
        decoder.decode(decode::FILE, 12, 0, 43, usize::MAX, &open),
        None
    );
    decoder.decode(decode::FILE, 12, 1, 43, 8, &open);
    assert_eq!(
        decoder.decode(decode::FILE, 16, 1, 43, 8, &write),
        Some(Event::File {
            pid: 43,
            op: "write".into(),
            path: "a.rs".into()
        })
    );
    // Its number after its end belongs to nobody, or to a process of others.
    decoder.decode(decode::PROCESS, 2, 1, 7, 8, &43_u32.to_le_bytes());
    let foreign = [43_u32, 1, 0, 90, 0, 0].map(u32::to_le_bytes).concat();
    for start in [&[][..], &foreign] {
        decoder.decode(decode::PROCESS, 1, 0, 7, 8, start);
        decoder.decode(decode::FILE, 12, 1, 43, 8, &open);
        assert_eq!(decoder.decode(decode::FILE, 16, 1, 43, 8, &write), None);
    }
}

fn fixture_payload(line: &str) -> Vec<u8> {
    let data = line.split_whitespace().last().unwrap();
    (0..data.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&data[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn denied_trace_reports_admin() {
    let errors: Vec<_> = TRACE
        .lines()
        .filter_map(|l| l.strip_prefix("error "))
        .collect();
    assert_eq!(errors.len(), 2);
    for code in errors {
        let err = native::status(code.parse().unwrap()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(err.to_string(), "ETW needs admin");
    }
}

#[test]
fn replay_windows_provider_records() {
    let mut decoder = Decoder::default();
    let mut lines = String::new();
    for line in TRACE.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields[0] == "error" {
            continue;
        }
        let data = fields.last().unwrap();
        let data: Vec<_> = (0..data.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&data[i..i + 2], 16).unwrap())
            .collect();
        let provider = match fields[0] {
            "scope" => {
                decoder.scope(read_scope(&mut &data[..]).unwrap());
                continue;
            }
            hex => u128::from_str_radix(hex, 16).unwrap(),
        };
        let header = EVENT_HEADER {
            ProviderId: GUID::from_u128(provider),
            EventDescriptor: EVENT_DESCRIPTOR {
                Id: fields[1].parse().unwrap(),
                Version: fields[2].parse().unwrap(),
                ..Default::default()
            },
            ProcessId: fields[3].parse().unwrap(),
            Flags: fields[4].parse().unwrap(),
            ..Default::default()
        };
        let action = native::decode_header(&mut decoder, &header, &data);
        if let Some(row) = action.and_then(record) {
            lines.push_str(&row);
            lines.push('\n');
        }
    }
    let tree = Observation {
        run_id: "current".into(),
        processes: vec![ObservedProc {
            pid: 42,
            ppid: 1,
            command: "fixture".into(),
        }],
    };
    assert_eq!(lines.lines().count(), 5);
    let mut session = Session::new(Replay::new(lines.as_bytes()));
    assert_eq!(
        session.poll(&tree),
        [
            ExtensionEvent::file_event(42, "open", "a.rs"),
            ExtensionEvent::file_event(42, "write", "a.rs"),
            ExtensionEvent::file_event(42, "open", "a.rs"),
            ExtensionEvent::net_event(42, "tcp", "[2001:db8::1]:443"),
            ExtensionEvent::net_event(42, "tcp", "192.0.2.1:80"),
        ]
    );
}

#[test]
fn system_wide_process_tcp_and_dns_events() {
    use decode::{DNS, PROCESS, System, TCP, system};
    let mut start = vec![0u8; 24];
    start[..4].copy_from_slice(&77u32.to_le_bytes());
    start[20..24].copy_from_slice(&5u32.to_le_bytes());
    assert_eq!(
        system(PROCESS, 1, 3, 4, 8, &start),
        Some(System::Start { pid: 77, parent: 5 })
    );
    start[12..16].copy_from_slice(&6u32.to_le_bytes());
    assert_eq!(
        system(PROCESS, 1, 0, 4, 8, &start),
        Some(System::Start { pid: 77, parent: 6 })
    );
    assert_eq!(system(PROCESS, 2, 0, 4, 8, &start), Some(System::Exit(77)));
    assert_eq!(system(PROCESS, 1, 9, 4, 8, &start), None);
    let mut query: Vec<u8> = "api.openai.com\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    query.extend([1, 0, 0, 0]);
    assert_eq!(
        system(DNS, 3006, 0, 40, 8, &query),
        Some(System::Connect {
            pid: 40,
            remote: "api.openai.com".into()
        })
    );
    assert_eq!(system(DNS, 3006, 0, 40, 8, &[0, 0]), None);
    assert_eq!(system(TCP, 1002, 0, 40, 8, &[0; 8]), None);
}

#[test]
fn system_starts_are_read_at_once() {
    use decode::System;
    let seen = crate::Observed {
        pid: 9,
        parent: Some(2),
        image: "codex.exe".into(),
        ..Default::default()
    };
    let read = |pid, parent| {
        (pid == 9).then(|| crate::Observed {
            parent: Some(parent),
            ..seen.clone()
        })
    };
    assert_eq!(
        observe(System::Start { pid: 9, parent: 2 }, read),
        crate::Event::Start(Some(seen.clone()))
    );
    // Gone before it was read: nothing is recorded.
    assert_eq!(
        observe(System::Start { pid: 8, parent: 2 }, read),
        crate::Event::Start(None)
    );
    assert_eq!(observe(System::Exit(9), read), crate::Event::Exit(9));
}

#[test]
fn bytes_by_process_are_decoded_from_the_known_layouts_only() {
    use crate::observe::admin::Figure::{Read, Received, Sent, Written};
    use decode::{DISK, Moved, NETWORK, bytes};
    // Kernel-Network: PID and size first, then addresses and ports.
    let net = |pid: u32, size: u32, len: usize| {
        let mut data = [pid, size].map(u32::to_le_bytes).concat();
        data.resize(len, 0xAB);
        data
    };
    for (id, len, figure) in [
        (10, 36, Sent),
        (11, 28, Received),
        (26, 60, Sent),
        (27, 52, Received),
        (42, 28, Sent),
        (43, 28, Received),
        (58, 52, Sent),
        (59, 52, Received),
    ] {
        // The header names whoever was running: never the one that counts.
        let data = net(4321, 1500, len);
        assert_eq!(
            bytes(NETWORK, id, 0, 99, 8, &data),
            Some(Moved::Bytes(4321, figure, 1500)),
            "{id}"
        );
        // Another version or length is a layout nobody checked: it is said
        // to be unknown, and never counted.
        let unknown = Some(Moved::Unknown(figure));
        assert_eq!(bytes(NETWORK, id, 1, 99, 8, &data), unknown, "{id}");
        assert_eq!(bytes(NETWORK, id, 0, 99, 8, &data[..len - 1]), unknown);
        assert_eq!(bytes(NETWORK, id, 0, 99, 8, &net(1, 2, len + 4)), unknown);
    }
    // Connects, disconnects and repeats move nothing new.
    for id in [12, 13, 14, 15, 28, 44] {
        assert_eq!(bytes(NETWORK, id, 0, 99, 8, &net(1, 2, 28)), None, "{id}");
    }
    // Kernel-Disk: disk, flags, size; the process is the header's.
    let disk = |size: u32, width: usize| {
        let mut data = [0, 0x60043, size, 0].map(u32::to_le_bytes).concat();
        data.resize(32 + 2 * width, 0xCD);
        data
    };
    for width in [4, 8] {
        let data = disk(65536, width);
        assert_eq!(
            bytes(DISK, 10, 0, 77, width, &data),
            Some(Moved::Bytes(77, Read, 65536))
        );
        assert_eq!(
            bytes(DISK, 11, 0, 77, width, &data),
            Some(Moved::Bytes(77, Written, 65536))
        );
        let unknown = Some(Moved::Unknown(Written));
        assert_eq!(bytes(DISK, 11, 0, 77, 12 - width, &data), unknown);
    }
    assert_eq!(
        bytes(DISK, 11, 0, 77, 16, &disk(1, 16)),
        Some(Moved::Unknown(Written))
    );
    // A flush has no size; other providers are not counted here.
    assert_eq!(bytes(DISK, 14, 0, 77, 8, &disk(1, 8)), None);
    assert_eq!(bytes(decode::TCP, 10, 0, 77, 8, &net(1, 2, 36)), None);
}

#[test]
fn a_session_that_a_crash_left_under_the_helpers_name_is_stopped_and_taken_over() {
    use super::native::taken_over;
    use std::cell::Cell;
    let exists = || io::Error::from_raw_os_error(183);
    // Nothing is left: started once, and nothing is stopped.
    let (starts, stops) = (Cell::new(0), Cell::new(0));
    let stop = || -> io::Result<()> {
        stops.set(stops.get() + 1);
        Ok(())
    };
    let fresh = || -> io::Result<u32> {
        starts.set(starts.get() + 1);
        Ok(7)
    };
    assert_eq!(taken_over(fresh, stop).unwrap(), 7);
    assert_eq!((starts.get(), stops.get()), (1, 0));
    // One is left: it is stopped, and the second start is this one's.
    starts.set(0);
    let left = || -> io::Result<u32> {
        starts.set(starts.get() + 1);
        match starts.get() {
            1 => Err(exists()),
            _ => Ok(8),
        }
    };
    assert_eq!(taken_over(left, stop).unwrap(), 8);
    assert_eq!((starts.get(), stops.get()), (2, 1));
    // It cannot be stopped: no second start, and the error says so.
    starts.set(0);
    let held = || -> io::Result<u32> {
        starts.set(starts.get() + 1);
        Err(exists())
    };
    let kept = || -> io::Result<()> { Err(io::Error::from_raw_os_error(5)) };
    assert_eq!(taken_over(held, kept).unwrap_err().raw_os_error(), Some(5));
    assert_eq!(starts.get(), 1);
    // Still there after the stop: once more and no further.
    starts.set(0);
    stops.set(0);
    assert_eq!(
        taken_over(held, stop).unwrap_err().raw_os_error(),
        Some(183)
    );
    assert_eq!((starts.get(), stops.get()), (2, 1));
    // Any other failure is not a session to take over.
    starts.set(0);
    stops.set(0);
    let denied = || -> io::Result<u32> {
        starts.set(starts.get() + 1);
        Err(io::Error::from_raw_os_error(5))
    };
    assert_eq!(
        taken_over(denied, stop).unwrap_err().raw_os_error(),
        Some(5)
    );
    assert_eq!((starts.get(), stops.get()), (1, 0));
}

#[test]
fn a_session_that_is_gone_already_counts_as_stopped() {
    use super::native::stopped;
    assert_eq!(stopped(0), 0);
    assert_eq!(stopped(4201), 0);
    // Any other answer is the system's own.
    assert_eq!(stopped(5), 5);
    assert_eq!(stopped(183), 183);
}
