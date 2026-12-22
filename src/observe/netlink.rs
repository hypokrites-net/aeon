// SPDX-License-Identifier: BSD-3-Clause
//! Linux proc connector messages (linux/cn_proc.h): exec and exit only.
//! No BPF program is involved, so no GPL-only kernel interface either.

/// One decoded proc connector message.
#[derive(Debug, PartialEq, Eq)]
pub enum Proc {
    Exec(u32),
    Exit(u32),
    /// The kernel dropped messages (NLMSG_OVERRUN or an error report).
    Lost,
}

const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NLMSG_OVERRUN: u16 = 4;
const CN_IDX_PROC: u32 = 1;
const HEADER: usize = 16;
const CN_MSG: usize = 20;
const EVENT_HEADER: usize = 16;
pub const PROC_EVENT_EXEC: u32 = 0x2;
pub const PROC_EVENT_EXIT: u32 = 0x8000_0000;

fn word(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn half(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_ne_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn event(msg: &[u8]) -> Option<Proc> {
    // cn_msg: id.idx, id.val, seq, ack, len, flags; then proc_event.
    if word(msg, 0)? != CN_IDX_PROC {
        return None;
    }
    let len = usize::from(half(msg, 16)?);
    let body = msg.get(CN_MSG..CN_MSG + len)?;
    let what = word(body, 0)?;
    let data = body.get(EVENT_HEADER..)?;
    // Both layouts start with pid then tgid; only whole processes count.
    let (pid, tgid) = (word(data, 0)?, word(data, 4)?);
    match what {
        PROC_EVENT_EXEC => Some(Proc::Exec(tgid)),
        PROC_EVENT_EXIT if pid == tgid => Some(Proc::Exit(tgid)),
        _ => None,
    }
}

/// Decode one datagram, which may hold several netlink messages.
pub fn parse(buf: &[u8]) -> Vec<Proc> {
    let mut out = Vec::new();
    let mut at = 0;
    while let (Some(len), Some(kind)) = (word(buf, at), half(buf, at + 4)) {
        let len = len as usize;
        if len < HEADER || at + len > buf.len() {
            break;
        }
        let msg = &buf[at + HEADER..at + len];
        match kind {
            NLMSG_OVERRUN => out.push(Proc::Lost),
            NLMSG_ERROR if word(msg, 0).is_some_and(|e| e != 0) => out.push(Proc::Lost),
            NLMSG_DONE => out.extend(event(msg)),
            _ => {}
        }
        at += len.next_multiple_of(4);
    }
    out
}

/// The subscribe request: PROC_CN_MCAST_LISTEN to the proc connector.
pub fn listen(port: u32) -> Vec<u8> {
    let total = HEADER + CN_MSG + 4;
    let mut m = Vec::with_capacity(total);
    m.extend((total as u32).to_ne_bytes());
    m.extend(NLMSG_DONE.to_ne_bytes());
    m.extend(0u16.to_ne_bytes());
    m.extend(0u32.to_ne_bytes());
    m.extend(port.to_ne_bytes());
    m.extend(CN_IDX_PROC.to_ne_bytes());
    m.extend(1u32.to_ne_bytes()); // CN_VAL_PROC
    m.extend(0u32.to_ne_bytes());
    m.extend(0u32.to_ne_bytes());
    m.extend(4u16.to_ne_bytes());
    m.extend(0u16.to_ne_bytes());
    m.extend(1u32.to_ne_bytes()); // PROC_CN_MCAST_LISTEN
    m
}

/// Whether /proc/self/status's CapEff grants CAP_NET_ADMIN (12), which the
/// kernel requires to join the proc connector group.
pub fn can_listen(status: &str) -> bool {
    status
        .lines()
        .find_map(|l| l.strip_prefix("CapEff:"))
        .and_then(|v| u64::from_str_radix(v.trim(), 16).ok())
        .is_some_and(|caps| caps & (1 << 12) != 0)
}

#[cfg(test)]
pub(crate) fn message(what: u32, pid: u32, tgid: u32) -> Vec<u8> {
    let body = EVENT_HEADER + 16;
    let total = HEADER + CN_MSG + body;
    let mut m = Vec::new();
    m.extend((total as u32).to_ne_bytes());
    m.extend(NLMSG_DONE.to_ne_bytes());
    m.extend([0; 10]);
    m.extend(CN_IDX_PROC.to_ne_bytes());
    m.extend(1u32.to_ne_bytes());
    m.extend([0; 8]);
    m.extend((body as u16).to_ne_bytes());
    m.extend([0; 2]);
    m.extend(what.to_ne_bytes());
    m.extend([0; 12]);
    m.extend(pid.to_ne_bytes());
    m.extend(tgid.to_ne_bytes());
    m.extend([0; 8]);
    m
}
