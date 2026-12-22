// SPDX-License-Identifier: BSD-3-Clause
//! The netlink proc connector source. Needs CAP_NET_ADMIN; without it
//! `open` fails and the collector scans /proc instead.
#![allow(unsafe_code)]
use super::{
    Feed,
    netlink::{self, Proc},
};
use crate::{Event, Observed, linux::ProcSource, live::proc::Proc as ProcFs};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender, TrySendError},
    },
    thread,
};

const AF_NETLINK: i32 = 16;
const SOCK_DGRAM: i32 = 2;
const SOCK_CLOEXEC: i32 = 0o2000000;
const NETLINK_CONNECTOR: i32 = 11;
const ENOBUFS: i32 = 105;

#[repr(C)]
struct SockaddrNl {
    family: u16,
    pad: u16,
    pid: u32,
    groups: u32,
}

unsafe extern "C" {
    fn socket(domain: i32, kind: i32, protocol: i32) -> i32;
    fn bind(fd: i32, addr: *const SockaddrNl, len: u32) -> i32;
    fn send(fd: i32, buf: *const u8, len: usize, flags: i32) -> isize;
    fn recv(fd: i32, buf: *mut u8, len: usize, flags: i32) -> isize;
    fn close(fd: i32) -> i32;
}

struct Socket(i32);
impl Drop for Socket {
    fn drop(&mut self) {
        // SAFETY: the descriptor is owned and closed once.
        unsafe { close(self.0) };
    }
}

pub(super) fn open() -> io::Result<Feed> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    if !netlink::can_listen(&status) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // SAFETY: plain socket calls on an owned descriptor and local buffers.
    let fd = unsafe { socket(AF_NETLINK, SOCK_DGRAM | SOCK_CLOEXEC, NETLINK_CONNECTOR) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let socket = Socket(fd);
    let port = std::process::id();
    let addr = SockaddrNl {
        family: AF_NETLINK as u16,
        pad: 0,
        pid: port,
        groups: 1, // CN_IDX_PROC
    };
    if unsafe { bind(fd, &addr, size_of::<SockaddrNl>() as u32) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let request = netlink::listen(port);
    if unsafe { send(fd, request.as_ptr(), request.len(), 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let (tx, rx) = mpsc::sync_channel(4096);
    let lost = Arc::new(AtomicBool::new(false));
    let flag = lost.clone();
    thread::Builder::new()
        .name("proc-connector".into())
        .spawn(move || read(socket, &tx, &flag))?;
    Ok(Feed {
        name: "proc connector",
        events: rx,
        lost,
        guard: None,
    })
}

fn read(socket: Socket, tx: &SyncSender<Event>, lost: &AtomicBool) {
    let mut buf = vec![0u8; 64 << 10];
    loop {
        // SAFETY: buf outlives the call; the length bounds the write.
        let n = unsafe { recv(socket.0, buf.as_mut_ptr(), buf.len(), 0) };
        if n < 0 {
            if io::Error::last_os_error().raw_os_error() == Some(ENOBUFS) {
                lost.store(true, Ordering::Release);
                continue;
            }
            return;
        }
        for item in netlink::parse(&buf[..n as usize]) {
            let event = match item {
                Proc::Lost => {
                    lost.store(true, Ordering::Release);
                    continue;
                }
                Proc::Exit(pid) => Event::Exit(pid),
                // Read argv, cwd and title now: the process may soon leave.
                // An exec into an unrecognised image ends the old record.
                Proc::Exec(pid) => {
                    observed(pid).map_or(Event::Exit(pid), |p| Event::Start(Some(p)))
                }
            };
            match tx.try_send(event) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => lost.store(true, Ordering::Release),
                Err(TrySendError::Disconnected(_)) => return,
            }
        }
    }
}

fn observed(pid: u32) -> Option<Observed> {
    let c = crate::linux::command(&ProcFs, pid)?;
    let parent = ProcFs
        .read(&format!("{pid}/stat"))
        .ok()
        .and_then(|s| crate::linux::parse_proc_stat(pid, &s))
        .map(|s| s.parent);
    Some(Observed {
        pid,
        parent,
        image: c.image,
        argv: c.argv,
        cwd: c.cwd,
        title: c.title,
    })
}
