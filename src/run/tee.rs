// SPDX-License-Identifier: BSD-3-Clause
//! What the command prints, copied to its logs and passed on.
use super::child::opens_tui;
use super::{elapsed_ms, log, watchdog};
use std::io::{self, IsTerminal, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

pub(super) enum Mirror {
    Out,
    Err,
}

impl Mirror {
    fn is_terminal(&self) -> bool {
        match self {
            Mirror::Out => io::stdout().is_terminal(),
            Mirror::Err => io::stderr().is_terminal(),
        }
    }

    fn write(&self, bytes: &[u8]) {
        match self {
            Mirror::Out => {
                let mut out = io::stdout().lock();
                let _ = out.write_all(bytes);
                let _ = out.flush();
            }
            Mirror::Err => {
                let mut err = io::stderr().lock();
                let _ = err.write_all(bytes);
                let _ = err.flush();
            }
        }
    }
}

pub(super) struct Output {
    pub calls: log::ModelCalls,
    pub window: Mutex<watchdog::LogWindow>,
    pub started: Instant,
    pub first: std::sync::OnceLock<u64>,
    pub bytes: AtomicU64,
    pub timestamp: AtomicU64,
    pub tui: AtomicBool,
}

impl Output {
    pub fn new(started: Instant) -> Self {
        Self {
            calls: log::ModelCalls::default(),
            window: Mutex::default(),
            started,
            first: Default::default(),
            bytes: AtomicU64::new(0),
            timestamp: AtomicU64::new(0),
            tui: AtomicBool::new(false),
        }
    }
}

/// Copy a pipe to its log and to Aeon's own output. Secrets are blanked in
/// both; only a terminal, which keeps nothing, shows them as they came.
pub(super) fn tee(
    from: impl Read + Send + 'static,
    file: super::output::Log,
    mirror: Mirror,
    last_output: Arc<Output>,
) -> JoinHandle<()> {
    let err = matches!(mirror, Mirror::Err);
    let terminal = mirror.is_terminal();
    // Without a window only the word that the run has begun goes there.
    let quiet = super::background::inside();
    let show = move |bytes: &[u8]| {
        if !quiet {
            mirror.write(bytes);
        }
    };
    copy(from, file, err, terminal, show, last_output)
}

fn copy(
    from: impl Read + Send + 'static,
    mut file: super::output::Log,
    err: bool,
    terminal: bool,
    mut show: impl FnMut(&[u8]) + Send + 'static,
    last_output: Arc<Output>,
) -> JoinHandle<()> {
    let mut stream = log::ModelStream::default();
    // The last bytes of the previous read, so a sequence split across reads is seen.
    let mut carry: Vec<u8> = Vec::with_capacity(16);
    crate::secrets::pipe(from, crate::secrets::known(), move |raw, clean, last| {
        let n = raw.len();
        if n > 0 {
            carry.extend_from_slice(&raw[..n.min(16)]);
            if opens_tui(&carry) || opens_tui(raw) {
                last_output.tui.store(true, Ordering::Relaxed);
            }
            carry.clear();
            carry.extend_from_slice(&raw[n.saturating_sub(8)..]);
            last_output
                .first
                .get_or_init(|| elapsed_ms(&last_output.started));
            last_output.bytes.fetch_add(n as u64, Ordering::Relaxed);
            last_output.timestamp.fetch_max(
                super::log::epoch(std::time::SystemTime::now()),
                Ordering::Relaxed,
            );
        }
        if !clean.is_empty() {
            last_output
                .window
                .lock()
                .unwrap()
                .append(usize::from(err), clean);
            let _ = file.write(clean);
            stream.feed(clean, &last_output.calls);
        }
        if last {
            stream.feed(b"\n", &last_output.calls);
        }
        let own = if terminal { raw } else { clean };
        if !own.is_empty() {
            show(own);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_and_what_is_passed_on_hold_no_secret() {
        let dir = crate::scratch::test_dir("tee");
        let text = "one\nTOKEN=made-up\nmodel: m\ntokens used\n12\nend \x1b[?1049h";
        let want = "one\nTOKEN=[redacted]\nmodel: m\ntokens used\n12\nend \x1b[?1049h";
        for terminal in [false, true] {
            let output = Arc::new(Output::new(Instant::now()));
            let shown = Arc::new(Mutex::new(Vec::new()));
            let show = {
                let shown = shown.clone();
                move |b: &[u8]| shown.lock().unwrap().extend_from_slice(b)
            };
            let path = dir.join("stdout.log");
            let file = super::super::output::Log::open(&path, false).unwrap();
            let from = io::Cursor::new(text.as_bytes());
            copy(from, file, false, terminal, show, output.clone())
                .join()
                .unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), want);
            // Only a terminal shows it as it came.
            let shown = String::from_utf8(shown.lock().unwrap().clone()).unwrap();
            assert_eq!(shown, if terminal { text } else { want });
            assert_eq!(output.bytes.load(Ordering::Relaxed), text.len() as u64);
            assert!(output.tui.load(Ordering::Relaxed) && output.first.get().is_some());
            let mut actions = log::ActionLog::create(&dir.join("a.jsonl"), "r").unwrap();
            output.calls.flush(&mut actions).unwrap();
            drop(actions);
            let events = std::fs::read_to_string(dir.join("a.jsonl")).unwrap();
            assert_eq!(events.matches("model_call").count(), 1);
        }
    }
}
