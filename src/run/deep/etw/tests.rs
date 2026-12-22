// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use crate::run::{
    EventCollector, ExtensionEvent, ObservedProc,
    deep::{EtwRecord, Session, linux::tests::Recording, tests::tree},
    log::ActionLog,
    write_events,
};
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
}

fn fixture_payload(line: &str) -> Vec<u8> {
    let data = line.split_whitespace().last().unwrap();
    (0..data.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&data[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn deep_replays_match_one_action_log_expectation() {
    let linux = concat!(
        "43\tfork\t42\n43\topen\ta.rs\n43\twrite\ta.rs\n43\tsend\ttcp\t192.0.2.1:80\t128\n",
        "43\texit\tchild\n43\twrite\tstale.rs\n43\tsend\ttcp\t192.0.2.1:80\t9\n",
        "43\tfork\t90\n43\topen\ta.rs\n43\twrite\ta.rs\n43\tsend\ttcp\t192.0.2.1:80\t64\n",
        "43\texit\tchild\n43\tfork\t42\n43\topen\ta.rs\n43\twrite\ta.rs\n",
        "43\treceive\ttcp\t192.0.2.1:80\t256\n",
        "loss\t4\t0\nloss\t1\t2\n\n",
        "loss\t0\t3\n\nloss\t0\t0\n",
    );
    let open = fixture_payload(TRACE.lines().nth(3).unwrap());
    let write = fixture_payload(TRACE.lines().nth(4).unwrap());
    let start = |parent| [43_u32, 1, 0, parent, 0, 0].map(u32::to_le_bytes).concat();
    let child = start(42);
    let foreign = start(90);
    let stop = 43_u32.to_le_bytes();
    let reused = [43_u32, 2, 0, 3, 0, 42, 0, 0, 0, 0, 0]
        .map(u32::to_le_bytes)
        .concat();
    let file = |id, data| EtwRecord::Provider {
        provider: decode::FILE,
        id,
        version: 1,
        pid: 43,
        width: 8,
        data,
    };
    let process = |id, version, data| EtwRecord::Provider {
        provider: decode::PROCESS,
        id,
        version,
        pid: 7,
        width: 8,
        data,
    };
    let packet = |sending, bytes: u32| {
        let mut data = vec![0; if sending { 40 } else { 32 }];
        data[0..4].copy_from_slice(&43_u32.to_le_bytes());
        data[4..8].copy_from_slice(&bytes.to_le_bytes());
        let addr = if sending { 8 } else { 12 };
        let port = if sending { 16 } else { 18 };
        data[addr..addr + 4].copy_from_slice(&[192, 0, 2, 1]);
        data[port..port + 2].copy_from_slice(&80_u16.to_be_bytes());
        data
    };
    let outbound = packet(true, 128);
    let stale = packet(true, 9);
    let other_run = packet(true, 64);
    let inbound = packet(false, 256);
    let tcp = |id, data| EtwRecord::Provider {
        provider: 0x9a280ac0_c8e0_11d1_84e2_00c04fb998a2,
        id,
        version: 2,
        pid: 7,
        width: 8,
        data,
    };
    let loss = |events_lost, realtime_buffers_lost| EtwRecord::Loss {
        events_lost,
        realtime_buffers_lost,
    };
    let etw = || {
        [
            process(1, 0, &child),
            file(12, &open),
            file(16, &write),
            tcp(10, &outbound),
            process(2, 1, &stop),
            file(16, &write),
            tcp(10, &stale),
            process(1, 0, &foreign),
            file(12, &open),
            file(16, &write),
            tcp(10, &other_run),
            process(2, 1, &stop),
            process(1, 3, &reused),
            file(16, &write),
            file(12, &open),
            file(16, &write),
            tcp(11, &inbound),
            loss(4, 0),
            loss(5, 2),
            EtwRecord::EndSample,
            loss(5, 5),
            EtwRecord::EndSample,
            loss(5, 5),
        ]
        .into_iter()
    };

    for (root, run_id, expected_network) in [
        (42, "first", vec![("send", 128), ("receive", 256)]),
        (90, "second", vec![("send", 64)]),
    ] {
        let mut observation = tree();
        observation.run_id = run_id.into();
        observation.processes[0].pid = root;
        let mut expected = Vec::new();
        for (direction, bytes) in expected_network {
            expected.extend([
                serde_json::json!({"type":"file","pid":43,"op":"open","path":"a.rs"}),
                serde_json::json!({"type":"file","pid":43,"op":"write","path":"a.rs"}),
                serde_json::json!({"type":"net","pid":43,"proto":"tcp","remote":"192.0.2.1:80",
                    "direction":direction,"bytes":bytes}),
            ]);
        }
        expected.extend([
            serde_json::json!({"type":"deep_loss","dropped_events":5,"lost_buffers":2,
                "total_dropped_events":5,"total_lost_buffers":2}),
            serde_json::json!({"type":"deep_loss","dropped_events":0,"lost_buffers":3,
                "total_dropped_events":5,"total_lost_buffers":5}),
        ]);
        for (source, collector) in [
            (
                "linux",
                &mut Session::new(Recording(linux.lines())) as &mut dyn EventCollector,
            ),
            (
                "etw",
                &mut Session::new(Replay::etw(etw())) as &mut dyn EventCollector,
            ),
        ] {
            let path = std::env::temp_dir().join(format!(
                "deep-replay-{source}-{run_id}-{}-{}.jsonl",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let mut log = ActionLog::create(&path, run_id).unwrap();
            for sample in 0..3 {
                let events = collector.poll(&observation);
                assert_eq!(
                    events
                        .iter()
                        .filter(|event| event.kind == "deep_loss")
                        .count(),
                    usize::from(sample < 2),
                    "{source} {run_id} sample {sample}",
                );
                write_events(&mut log, events).unwrap();
            }
            drop(log);
            let raw = std::fs::read_to_string(&path).unwrap();
            std::fs::remove_file(path).unwrap();
            let mut actions: Vec<serde_json::Value> = raw
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            actions.retain(|action| {
                !matches!(
                    action["type"].as_str(),
                    Some("kernel_exit" | "resources" | "end")
                )
            });
            for action in &mut actions {
                assert_eq!(action["schema"], 1);
                assert_eq!(action["run_id"], run_id);
                let obj = action.as_object_mut().unwrap();
                for field in ["schema", "run_id", "ts"] {
                    obj.remove(field).unwrap();
                }
            }
            assert_eq!(actions, expected, "{source} {run_id}");
        }
    }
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
