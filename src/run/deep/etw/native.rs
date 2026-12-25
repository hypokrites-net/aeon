// SPDX-License-Identifier: BSD-3-Clause
//! Windows ETW ownership and callback boundary.
#![allow(unsafe_code)]
use super::{
    ADMIN,
    decode::{self, DISK, DNS, Decoder, FILE, NETWORK, PROCESS, System, TCP},
    record,
};
use std::{
    io::{self, Write},
    ptr::null,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, SyncSender},
    },
    thread,
    time::Duration,
};
use windows_sys::{
    Win32::{System::Diagnostics::Etw::*, UI::Shell::IsUserAnAdmin},
    core::GUID,
};

pub(super) fn check_admin() -> io::Result<()> {
    // SAFETY: checks only the calling token, with no arguments.
    status(if unsafe { IsUserAnAdmin() } == 0 {
        5
    } else {
        0
    })
}

pub(super) fn status(code: u32) -> io::Result<()> {
    match code {
        0 => Ok(()),
        5 | 1314 => Err(io::Error::new(io::ErrorKind::PermissionDenied, ADMIN)),
        _ => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

#[repr(C)]
struct Properties {
    props: EVENT_TRACE_PROPERTIES,
    name: [u16; 128],
}
/// The last field: say on stderr what went wrong at the stop. Not while a
/// screen is drawn.
pub(super) struct Owned(CONTROLTRACE_HANDLE, Properties, bool);
// SAFETY: the handle and properties are plain data owned by this value; the
// pointer-sized fields of the properties are never dereferenced here.
unsafe impl Send for Owned {}
impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: constructed only after StartTraceW succeeds. Stop by the
        // returned handle, never by a name that could belong to another trace.
        let code =
            unsafe { ControlTraceW(self.0, null(), &mut self.1.props, EVENT_TRACE_CONTROL_STOP) };
        if !self.2 {
            return;
        }
        if code != 0 {
            eprintln!("deep: ETW stop failed ({code})");
        }
        if self.1.props.EventsLost != 0 || self.1.props.RealTimeBuffersLost != 0 {
            eprintln!("deep: gap in ETW events (buffers lost)");
        }
    }
}

fn start(name: &[u16], providers: &[(u128, u64)]) -> io::Result<Owned> {
    let mut props = Properties {
        props: Default::default(),
        name: [0; 128],
    };
    props.props.Wnode.BufferSize = size_of::<Properties>() as u32;
    props.props.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    props.props.Wnode.ClientContext = 1;
    props.props.LoggerNameOffset = std::mem::offset_of!(Properties, name) as u32;
    props.props.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    props.props.FlushTimer = 1;
    let mut handle = CONTROLTRACE_HANDLE::default();
    // SAFETY: nul-terminated name and aligned properties with trailing storage.
    status(unsafe { StartTraceW(&mut handle, name.as_ptr(), &mut props.props) })?;
    let owned = Owned(handle, props, true);
    for &(provider, mask) in providers {
        enable(&owned, provider, mask)?;
    }
    Ok(owned)
}

fn enable(session: &Owned, provider: u128, mask: u64) -> io::Result<()> {
    // SAFETY: owned handle and valid GUID for the duration of the call.
    status(unsafe {
        EnableTraceEx2(
            session.0,
            &GUID::from_u128(provider),
            EVENT_CONTROL_CODE_ENABLE_PROVIDER,
            4,
            mask,
            0,
            2000,
            null(),
        )
    })
}

unsafe extern "system" fn receive(raw: *mut EVENT_RECORD) {
    // SAFETY: ProcessTrace provides a record and payload for this callback
    // only. consume holds the Arc backing UserContext until ProcessTrace ends.
    let event = unsafe { &*raw };
    if event.UserData.is_null() {
        return;
    }
    let h = &event.EventHeader;
    let data = unsafe {
        std::slice::from_raw_parts(event.UserData.cast::<u8>(), event.UserDataLength as usize)
    };
    let state = unsafe { &*event.UserContext.cast::<Mutex<Decoder>>() };
    let Ok(mut decoder) = state.lock() else {
        return;
    };
    let action = decode_header(&mut decoder, h, data);
    drop(decoder);
    if let Some(line) = action.and_then(record) {
        let _ = writeln!(io::stdout().lock(), "{line}");
    }
}

pub(super) fn decode_header(
    decoder: &mut Decoder,
    h: &EVENT_HEADER,
    data: &[u8],
) -> Option<super::Event> {
    decoder.decode(
        provider(h),
        h.EventDescriptor.Id,
        h.EventDescriptor.Version,
        h.ProcessId,
        width(h),
        data,
    )
}

fn provider(h: &EVENT_HEADER) -> u128 {
    let g = h.ProviderId;
    (g.data1 as u128) << 96
        | (g.data2 as u128) << 80
        | (g.data3 as u128) << 64
        | u64::from_be_bytes(g.data4) as u128
}

fn width(h: &EVENT_HEADER) -> usize {
    if u32::from(h.Flags) & EVENT_HEADER_FLAG_32_BIT_HEADER != 0 {
        4
    } else {
        8
    }
}

/// Where the system-wide callback delivers; `lost` marks a full queue.
/// Bytes are counted here and not queued: there are many such events.
pub(super) struct Sink {
    pub(super) tx: SyncSender<System>,
    pub(super) lost: Arc<AtomicBool>,
    pub(super) bytes: Arc<crate::observe::admin::Counters>,
}

unsafe extern "system" fn receive_system(raw: *mut EVENT_RECORD) {
    // SAFETY: as in `receive`; the consumer thread holds the Arc<Sink>
    // backing UserContext until ProcessTrace returns.
    let event = unsafe { &*raw };
    if event.UserData.is_null() {
        return;
    }
    let h = &event.EventHeader;
    let data = unsafe {
        std::slice::from_raw_parts(event.UserData.cast::<u8>(), event.UserDataLength as usize)
    };
    let sink = unsafe { &*event.UserContext.cast::<Sink>() };
    let (id, version) = (h.EventDescriptor.Id, h.EventDescriptor.Version);
    match decode::bytes(provider(h), id, version, h.ProcessId, width(h), data) {
        Some(decode::Moved::Bytes(pid, figure, bytes)) => {
            return sink.bytes.add(pid, figure, bytes);
        }
        Some(decode::Moved::Unknown(figure)) => return sink.bytes.unknown(figure),
        None => {}
    }
    if let Some(found) = decode::system(
        provider(h),
        h.EventDescriptor.Id,
        h.EventDescriptor.Version,
        h.ProcessId,
        width(h),
        data,
    ) && sink.tx.try_send(found).is_err()
    {
        sink.lost.store(true, Ordering::Release);
    }
}

/// Start the system-wide Kernel-Process, TCPIP and DNS-Client session.
/// Needs admin. Dropping the returned session stops it, which ends the
/// consumer thread and closes `sink`. Also says whether it counts the bytes
/// of the network (Kernel-Network, IPv4 and IPv6) and of the disks
/// (Kernel-Disk): without them the events come all the same.
pub(super) fn system(sink: Sink) -> io::Result<(Owned, [bool; 2])> {
    let name = format!("aeon-system-{}", std::process::id());
    let providers = [(PROCESS, 0x10), (TCP, 0x4_0000_0000), (DNS, 0)];
    system_as(sink, &name, &providers, false)
}

/// The one name of the session that the helper of admin mode has.
const HELPER: &str = "aeon-admin";

/// The helper's session: starts and ends and the bytes, nothing of where a
/// process connects to. Under one fixed name, so that a session which a
/// crash left behind is found, stopped and taken over.
pub(super) fn helper(sink: Sink) -> io::Result<(Owned, [bool; 2])> {
    system_as(sink, HELPER, &[(PROCESS, 0x10)], true)
}

/// Start under a name that a session left by a crash may still have: that
/// one is stopped, and the start tried once more.
pub(super) fn taken_over<T>(
    mut start: impl FnMut() -> io::Result<T>,
    stop: impl FnOnce() -> io::Result<()>,
) -> io::Result<T> {
    const ALREADY_EXISTS: i32 = 183;
    match start() {
        Err(e) if e.raw_os_error() == Some(ALREADY_EXISTS) => {
            stop()?;
            start()
        }
        other => other,
    }
}

/// What a stop by name says, when a session that is gone already (4201)
/// is as good as one that was stopped.
pub(super) fn stopped(code: u32) -> u32 {
    const NOT_FOUND: u32 = 4201;
    match code {
        NOT_FOUND => 0,
        code => code,
    }
}

/// Stop the session of this name, whoever started it.
fn stop_named(name: &[u16]) -> io::Result<()> {
    let mut props = Properties {
        props: Default::default(),
        name: [0; 128],
    };
    props.props.Wnode.BufferSize = size_of::<Properties>() as u32;
    props.props.LoggerNameOffset = std::mem::offset_of!(Properties, name) as u32;
    let none = CONTROLTRACE_HANDLE::default();
    // SAFETY: nul-terminated name and aligned properties with trailing storage.
    let code = unsafe {
        ControlTraceW(
            none,
            name.as_ptr(),
            &mut props.props,
            EVENT_TRACE_CONTROL_STOP,
        )
    };
    status(stopped(code))
}

fn system_as(
    sink: Sink,
    name: &str,
    providers: &[(u128, u64)],
    takeover: bool,
) -> io::Result<(Owned, [bool; 2])> {
    check_admin()?;
    let name: Vec<_> = format!("{name}\0").encode_utf16().collect();
    let mut owned = match takeover {
        true => taken_over(|| start(&name, providers), || stop_named(&name))?,
        false => start(&name, providers)?,
    };
    // F12 stops it while the live view is on the screen.
    owned.2 = false;
    let counted = [(NETWORK, 0x30), (DISK, 0)].map(|(p, mask)| enable(&owned, p, mask).is_ok());
    let sink = Arc::new(sink);
    thread::Builder::new()
        .name("etw-system".into())
        .spawn(move || {
            let context = Arc::as_ptr(&sink).cast_mut().cast();
            // An ended consumer closes the feed; the view then scans.
            let _ = open_trace(name, context, receive_system);
            drop(sink);
        })?;
    Ok((owned, counted))
}

fn consume(name: Vec<u16>, state: Arc<Mutex<Decoder>>) -> io::Result<()> {
    open_trace(name, Arc::as_ptr(&state).cast_mut().cast(), receive)
}

fn open_trace(
    mut name: Vec<u16>,
    context: *mut std::ffi::c_void,
    callback: unsafe extern "system" fn(*mut EVENT_RECORD),
) -> io::Result<()> {
    let mut log = EVENT_TRACE_LOGFILEW {
        LoggerName: name.as_mut_ptr(),
        Context: context,
        ..Default::default()
    };
    log.Anonymous1.ProcessTraceMode =
        PROCESS_TRACE_MODE_EVENT_RECORD | PROCESS_TRACE_MODE_REAL_TIME;
    log.Anonymous2.EventRecordCallback = Some(callback);
    // SAFETY: log, name and callback state outlive the synchronous consumer.
    unsafe {
        let reader = OpenTraceW(&mut log);
        if reader.Value == usize::MAX as u64 {
            return Err(io::Error::last_os_error());
        }
        let code = ProcessTrace(&reader, 1, null(), null());
        CloseTrace(reader);
        status(code)
    }
}

pub(super) fn trace(first: Vec<u32>, updates: Receiver<Vec<u32>>) -> io::Result<()> {
    let name: Vec<_> = format!("aeon-deep-{}\0", std::process::id())
        .encode_utf16()
        .collect();
    let mut decoder = Decoder::default();
    decoder.scope(first);
    let state = Arc::new(Mutex::new(decoder));
    let owned = start(
        &name,
        &[
            (PROCESS, 0x10),
            (FILE, 0x20 | 0x80 | 0x200),
            (TCP, 0x4_0000_0000),
        ],
    )?;
    let reader = state.clone();
    let worker = thread::Builder::new().spawn(move || consume(name, reader))?;
    while !worker.is_finished() {
        match updates.recv_timeout(Duration::from_millis(100)) {
            Ok(pids) => state
                .lock()
                .map_err(|_| io::Error::other("ETW decoder stopped"))?
                .scope(pids),
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(owned);
    worker
        .join()
        .map_err(|_| io::Error::other("ETW consumer stopped"))?
}
