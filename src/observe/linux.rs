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
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender, TrySendError},
    },
    thread,
};

pub(super) fn open() -> io::Result<Feed> {
    let socket = socket()?;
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
        // The proc connector tells of starts and ends, not of bytes.
        reads: None,
    })
}

/// The socket on which the kernel tells of every start and end. Needs
/// CAP_NET_ADMIN.
pub(super) fn socket() -> io::Result<OwnedFd> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    if !netlink::can_listen(&status) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let kind = libc::SOCK_DGRAM | libc::SOCK_CLOEXEC;
    // SAFETY: a plain call; the descriptor it gives is owned from here on.
    let socket = unsafe {
        let fd = libc::socket(libc::AF_NETLINK, kind, libc::NETLINK_CONNECTOR);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        OwnedFd::from_raw_fd(fd)
    };
    let port = std::process::id();
    // SAFETY: all zeros are a valid address.
    let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    addr.nl_family = libc::AF_NETLINK as u16;
    // The kernel gives the address: F12 may open a second socket while the
    // reader of the first still waits for its last event.
    addr.nl_pid = 0;
    addr.nl_groups = 1; // CN_IDX_PROC
    let request = netlink::listen(port);
    // SAFETY: the address and the request outlive the calls, which get their sizes.
    let done = unsafe {
        let fd = socket.as_raw_fd();
        libc::bind(fd, (&raw const addr).cast(), size_of_val(&addr) as u32) == 0
            && libc::send(fd, request.as_ptr().cast(), request.len(), 0) >= 0
    };
    if !done {
        return Err(io::Error::last_os_error());
    }
    Ok(socket)
}

/// Every message of the socket, until it fails or `each` says to stop.
pub(super) fn each(socket: OwnedFd, mut each: impl FnMut(Proc) -> bool) {
    let mut buf = vec![0u8; 64 << 10];
    loop {
        // SAFETY: buf outlives the call; the length bounds the write.
        let n = unsafe { libc::recv(socket.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0) };
        if n < 0 {
            match io::Error::last_os_error().raw_os_error() {
                Some(libc::ENOBUFS) if each(Proc::Lost) => {}
                Some(libc::EINTR) => {}
                _ => return,
            }
            continue;
        }
        for item in netlink::parse(&buf[..n as usize]) {
            if !each(item) {
                return;
            }
        }
    }
}

fn read(socket: OwnedFd, tx: &SyncSender<Event>, lost: &AtomicBool) {
    each(socket, |item| {
        let event = match item {
            Proc::Lost => {
                lost.store(true, Ordering::Release);
                return true;
            }
            Proc::Exit(pid) => Event::Exit(pid),
            // Read argv, cwd and title now: the process may soon leave.
            // An exec into an unrecognised image ends the old record.
            Proc::Exec(pid) => observed(pid).map_or(Event::Exit(pid), |p| Event::Start(Some(p))),
        };
        match tx.try_send(event) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => lost.store(true, Ordering::Release),
            Err(TrySendError::Disconnected(_)) => return false,
        }
        true
    })
}

/// What this process is, as this Aeon may read it.
pub(super) fn observed(pid: u32) -> Option<Observed> {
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
