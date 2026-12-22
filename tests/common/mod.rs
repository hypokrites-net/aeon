// SPDX-License-Identifier: BSD-3-Clause
use aeon::{Agent, Frame, Lifetime};
pub fn id(pid: u32) -> Lifetime {
    Lifetime {
        boot: 42,
        pid,
        start: 10,
    }
}

pub fn check_nested(frame: Frame, hz: u128) {
    assert_eq!(frame.host_busy, Some(0.5));
    assert_eq!(frame.trees.len(), 2);
    for (pid, agent) in [(1, Agent::Codex), (3, Agent::ClaudeCode)] {
        let (owner, tree) = &frame.trees[&id(pid)];
        assert_eq!(*owner, agent);
        assert_eq!(tree.members, [id(pid), id(pid + 1)]);
        assert_eq!(tree.resident_bytes.value, Some(24 * 1024));
        assert_eq!(tree.cpu_ticks.value, Some(hz));
        assert_eq!(tree.open_resources.value, Some(6));
        assert_eq!(tree.open_resources.known, 2);
        assert_eq!(tree.sockets.known, 2);
        assert_eq!(tree.sockets.value, Some(Default::default()));
        assert_eq!(tree.cores, Some(1.));
        assert_eq!(tree.host_share, Some(0.5));
    }
}
