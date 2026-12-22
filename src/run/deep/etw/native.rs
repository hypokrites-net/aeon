// SPDX-License-Identifier: BSD-3-Clause
//! Windows ETW ownership and callback boundary.
#![allow(unsafe_code)]
use super::{
    ADMIN,
    decode::{self, DNS, Decoder, FILE, PROCESS, System, TCP},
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
pub(super) struct Owned(CONTROLTRACE_HANDLE, Properties);
// SAFETY: the handle and properties are plain data owned by this value; the
// pointer-sized fields of the properties are never dereferenced here.
unsafe impl Send for Owned {}
impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: constructed only after StartTraceW succeeds. Stop by the
        // returned handle, never by a name that could belong to another trace.
        let code =
            unsafe { ControlTraceW(self.0, null(), &mut self.1.props, EVENT_TRACE_CONTROL_STOP) };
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
    let owned = Owned(handle, props);
    for &(provider, mask) in providers {
        // SAFETY: owned handle and valid GUID for the duration of the call.
        status(unsafe {
            EnableTraceEx2(
                handle,
                &GUID::from_u128(provider),
                EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                4,
                mask,
                0,
                2000,
                null(),
            )
        })?;
    }
    Ok(owned)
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
pub(super) struct Sink {
    pub(super) tx: SyncSender<System>,
    pub(super) lost: Arc<AtomicBool>,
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
/// consumer thread and closes `sink`.
pub(super) fn system(sink: Sink) -> io::Result<Owned> {
    check_admin()?;
    let name: Vec<_> = format!("aeon-system-{}\0", std::process::id())
        .encode_utf16()
        .collect();
    let owned = start(&name, &[(PROCESS, 0x10), (TCP, 0x4_0000_0000), (DNS, 0)])?;
    let sink = Arc::new(sink);
    thread::Builder::new()
        .name("etw-system".into())
        .spawn(move || {
            let context = Arc::as_ptr(&sink).cast_mut().cast();
            // An ended consumer closes the feed; the view then scans.
            let _ = open_trace(name, context, receive_system);
            drop(sink);
        })?;
    Ok(owned)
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
