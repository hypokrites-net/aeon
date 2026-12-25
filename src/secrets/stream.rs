// SPDX-License-Identifier: BSD-3-Clause
//! Secrets blanked in an output as it comes, in pieces of any size.
//!
//! Whole lines go on at once. The start of a line waits for its end, but no
//! longer than [`IDLE`] after the last byte came and [`LONGEST`] in all; what
//! was let go still counts when the rest of the line is judged. A line longer
//! than [`LIMIT`] goes on in parts, so little is ever kept in memory.
use super::scan::{self, End};
use super::{HIDDEN, Known};
use std::io::{self, Read};
use std::ops::Range;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Most bytes of an unfinished line that are kept.
const LIMIT: usize = 64 * 1024;
const IDLE: Duration = Duration::from_millis(250);
const LONGEST: Duration = Duration::from_secs(1);
/// A private key has no more lines than this.
const KEY_LINES: usize = 256;

pub(crate) struct Stream {
    known: Arc<Known>,
    /// The line whose end did not come yet.
    line: Vec<u8>,
    state: Line,
    /// Lines so far of a private key whose end did not come yet.
    key: Option<usize>,
    /// How many secrets were blanked.
    pub count: u64,
    found: Vec<Range<usize>>,
}

/// What is settled of the current line.
#[derive(Default)]
struct Line {
    /// Its first bytes that went on already, and whether the last of them
    /// went on as [`HIDDEN`].
    done: usize,
    hidden: bool,
    json: Option<bool>,
    /// A secret goes on from the part before.
    open: Option<End>,
}

/// The first `byte` in `t`, looked for eight bytes at a time.
pub(crate) fn position(byte: u8, t: &[u8]) -> Option<usize> {
    const LOW: u64 = 0x0101_0101_0101_0101;
    let mut at = 0;
    for eight in t.as_chunks().0 {
        let x = u64::from_le_bytes(*eight) ^ (LOW * u64::from(byte));
        let zero = x.wrapping_sub(LOW) & !x & (LOW << 7);
        if zero != 0 {
            return Some(at + zero.trailing_zeros() as usize / 8);
        }
        at += 8;
    }
    t[at..].iter().position(|b| *b == byte).map(|n| at + n)
}

/// A line without its end.
fn body(full: &[u8]) -> &[u8] {
    let ends = full.iter().rev();
    let ends = ends.take_while(|b| matches!(b, b'\n' | b'\r')).count();
    &full[..full.len() - ends]
}

/// How many bytes at the end of `t` start a colour code or an escape whose
/// rest did not come yet.
fn unfinished(t: &[u8]) -> usize {
    let near = &t[t.len().saturating_sub(64)..];
    let start = near.iter().rposition(|b| matches!(b, 0x1b | b'\\'));
    let Some(tail) = start.map(|i| &near[i..]) else {
        return 0;
    };
    let begun = match tail {
        [0x1b, ..] => scan::escape(tail) == 0,
        [_, b'u', ..] => tail.len() < 6 || tail[2..].starts_with(b"001") && scan::escape(tail) == 0,
        _ => tail.len() == 1,
    };
    if begun { tail.len() } else { 0 }
}

/// A text without its colour codes, and where each byte of it stood.
fn plain(t: &[u8]) -> (Vec<u8>, Vec<usize>) {
    let (mut text, mut from) = (Vec::with_capacity(t.len()), Vec::with_capacity(t.len()));
    let mut i = 0;
    while i < t.len() {
        // Only these can start one.
        let n = match t[i] {
            0x1b | b'\\' => scan::escape(&t[i..]),
            _ => 0,
        };
        if n == 0 {
            text.push(t[i]);
            from.push(i);
        }
        i += n.max(1);
    }
    (text, from)
}

impl Stream {
    pub(crate) fn new(known: Arc<Known>) -> Self {
        Self {
            known,
            line: Vec::new(),
            state: Line::default(),
            key: None,
            count: 0,
            found: Vec::new(),
        }
    }

    /// Take `bytes`; what can go on is added to `out`.
    pub(crate) fn feed(&mut self, mut bytes: &[u8], out: &mut Vec<u8>) {
        if !self.line.is_empty() {
            let Some(n) = position(b'\n', bytes) else {
                return self.push(bytes, out);
            };
            let (full, rest) = bytes.split_at(n + 1);
            bytes = rest;
            self.push(full, out);
            let line = std::mem::take(&mut self.line);
            self.whole(&line, out);
            self.line = line;
            self.line.clear();
        }
        // Lines without a secret go on together.
        let (mut same, mut at) = (0, 0);
        while let Some(n) = position(b'\n', &bytes[at..]) {
            let full = &bytes[at..at + n + 1];
            let key = self.judge(body(full)).key;
            if key || self.key.is_some() || !self.found.is_empty() {
                out.extend_from_slice(&bytes[same..at]);
                self.write(full, key, out);
                same = at + n + 1;
            }
            self.state = Line::default();
            at += n + 1;
        }
        out.extend_from_slice(&bytes[same..at]);
        bytes = &bytes[at..];
        self.push(bytes, out);
    }

    #[cfg(test)]
    pub(super) fn kept(&self) -> usize {
        self.line.capacity()
    }

    /// Whether something waits for the rest of its line.
    pub(super) fn waits(&self) -> bool {
        self.line.len() > self.state.done
    }

    /// Nothing more comes.
    pub(crate) fn finish(&mut self, out: &mut Vec<u8>) {
        let line = std::mem::take(&mut self.line);
        self.whole(&line, out);
    }

    /// Let go what waits; the last word may stay when `all` is not asked.
    pub(super) fn release(&mut self, all: bool, out: &mut Vec<u8>) {
        let line = std::mem::take(&mut self.line);
        let whole = &line[..line.len() - unfinished(&line)];
        let rest = self.part(whole);
        let to = if all { whole.len() } else { rest.settled };
        self.emit(whole, to, out);
        self.line = line;
    }

    fn push(&mut self, bytes: &[u8], out: &mut Vec<u8>) {
        for part in bytes.chunks(LIMIT) {
            self.line.extend_from_slice(part);
            if self.line.len() > LIMIT {
                self.cut(out);
            }
        }
    }

    /// Let go most of a long line.
    fn cut(&mut self, out: &mut Vec<u8>) {
        let mut line = std::mem::take(&mut self.line);
        let rest = self.part(&line);
        let json = self.state.json;
        if let Some(open) = rest.open {
            self.emit(&line, line.len(), out);
            // A backslash belongs to what follows.
            let keep = line.iter().rev().take_while(|b| **b == b'\\').count();
            line.drain(..line.len() - keep.min(64));
            self.state = Line {
                done: line.len(),
                hidden: true,
                json,
                open: Some(open),
            };
        } else {
            // A word of half the limit is no secret, or was one by now.
            let to = match line.len() - rest.settled > LIMIT / 2 {
                true => line.len(),
                false => rest.settled,
            };
            self.emit(&line, to, out);
            line.drain(..to);
            self.state = Line {
                done: self.state.done - to,
                hidden: self.state.hidden,
                json,
                open: None,
            };
        }
        self.line = line;
    }

    /// A line up to its end.
    fn whole(&mut self, full: &[u8], out: &mut Vec<u8>) {
        let key = self.judge(body(full)).key;
        self.write(full, key, out);
        self.state = Line::default();
    }

    /// Add a line that was judged; `key` when a private key follows.
    fn write(&mut self, full: &[u8], key: bool, out: &mut Vec<u8>) {
        let body = body(full);
        self.emit(body, body.len(), out);
        out.extend_from_slice(&full[body.len().max(self.state.done)..]);
        self.key = match self.key {
            _ if key => Some(0),
            Some(n) if self.inside(body) => Some(n + 1),
            _ => None,
        };
    }

    /// Whether `body` is a line of the private key that was started.
    fn inside(&self, body: &[u8]) -> bool {
        let Some(lines) = self.key else { return false };
        let words = body
            .split(u8::is_ascii_whitespace)
            .filter(|w| !w.is_empty())
            .count();
        // Prose and code are not: the marker was only mentioned.
        let header = || {
            let name = body.iter().take_while(|b| **b != b':').count();
            name < 24 && body[name..].starts_with(b": ")
        };
        lines < KEY_LINES
            && !body
                .windows(8)
                .any(|w| w == b"-----END" || w == b"-----BEG")
            && (words < 4 || header())
    }

    /// [`Stream::judge`] a line that goes on; what is settled stays so.
    fn part(&mut self, line: &[u8]) -> scan::Rest {
        let mut rest = self.judge(line);
        rest.settled = scan::before_address(line, rest.settled);
        // A known text may have only started where the line ends so far.
        let near = line.len().saturating_sub(4 * self.known.longest());
        rest.settled = rest.settled.min(near);
        for r in &self.found {
            if r.contains(&rest.settled) {
                rest.settled = r.start;
            }
        }
        rest
    }

    /// Put the secrets of the current line, so far `line`, into `found`.
    fn judge(&mut self, line: &[u8]) -> scan::Rest {
        self.found.clear();
        let json = *self.state.json.get_or_insert_with(|| scan::is_json(line));
        if self.inside(line) {
            if !line.trim_ascii().is_empty() && line.trim_ascii() != HIDDEN.as_bytes() {
                self.found.push(0..line.len());
            }
            return scan::Rest {
                open: Some(End::Line),
                ..Default::default()
            };
        }
        let mut from = 0;
        if let Some(open) = self.state.open {
            let end = open.find(line, 0);
            from = end.unwrap_or(line.len());
            if from > 0 {
                self.found.push(0..from);
            }
            if end.is_none() {
                return scan::Rest {
                    open: Some(open),
                    ..Default::default()
                };
            }
        }
        let first = self.found.len();
        match scan::scan(line, from, json, false, &mut self.found) {
            Ok(rest) => {
                self.add_known(line);
                rest
            }
            Err(scan::Coloured) => {
                let carried = self.found[..first].to_vec();
                self.found.clear();
                let (text, at) = plain(&line[from..]);
                let Ok(mut rest) = scan::scan(&text, 0, json, true, &mut self.found) else {
                    unreachable!("no colour codes are looked for in a plain text");
                };
                self.add_known(&text);
                let ends = |i: usize| if i == 0 { from } else { from + at[i - 1] + 1 };
                for r in &mut self.found {
                    *r = from + at[r.start]..ends(r.end);
                }
                rest.settled = ends(rest.settled);
                self.found.splice(0..0, carried);
                rest
            }
        }
    }

    /// Join the known texts in `text` to what was found.
    fn add_known(&mut self, text: &[u8]) {
        let before = self.found.len();
        self.known.find(text, &mut self.found);
        if self.found.len() > before {
            self.found.sort_by_key(|r| (r.start, r.end));
            let mut joined: Vec<Range<usize>> = Vec::with_capacity(self.found.len());
            for r in self.found.drain(..) {
                match joined.last_mut() {
                    Some(last) if r.start < last.end => last.end = last.end.max(r.end),
                    _ => joined.push(r),
                }
            }
            self.found = joined;
        }
    }

    /// Add `line` up to `to` to `out`, the secrets in `found` blanked and
    /// without what went on before.
    fn emit(&mut self, line: &[u8], to: usize, out: &mut Vec<u8>) {
        let before = self.state.done;
        let mut at = before;
        for r in &self.found {
            if r.end <= at {
                continue;
            }
            if r.start >= to {
                break;
            }
            if r.start > at {
                out.extend_from_slice(&line[at..r.start]);
                at = r.start;
            }
            // The rest of one that went on as blanked is not told again.
            let goes_on = r.start < before || r.start == 0 && self.state.open.is_some();
            if !(goes_on && self.state.hidden) {
                out.extend_from_slice(HIDDEN.as_bytes());
                self.count += 1;
            }
            // Colours stay as they are.
            while at < r.end {
                let n = match line[at] {
                    0x1b | b'\\' => scan::escape(&line[at..]).min(r.end - at),
                    _ => 0,
                };
                out.extend_from_slice(&line[at..at + n]);
                at += n.max(1);
            }
            self.state.hidden = true;
        }
        if at < to {
            out.extend_from_slice(&line[at..to]);
            self.state.hidden = false;
            at = to;
        }
        self.state.done = at;
    }
}

struct Shared<S> {
    stream: Stream,
    out: Vec<u8>,
    sink: S,
    /// When the last byte came, and the first that waits.
    last: Instant,
    since: Option<Instant>,
    asleep: bool,
    closed: bool,
}

impl<S: FnMut(&[u8], &[u8], bool)> Shared<S> {
    /// Hand on what came and what goes on.
    fn give(&mut self, raw: &[u8]) {
        (self.sink)(raw, &self.out, self.closed);
        self.out.clear();
        self.since = match self.stream.waits() {
            true => self.since.or(Some(self.last)),
            false => None,
        };
    }

    /// Let go what waited long enough.
    fn tick(&mut self, now: Instant) {
        let Some(since) = self.since else { return };
        let idle = now.saturating_duration_since(self.last) >= IDLE;
        if idle || now.saturating_duration_since(since) >= LONGEST {
            self.stream.release(idle, &mut self.out);
            self.since = Some(now);
            self.give(&[]);
            if idle {
                // What is left cannot go on before more comes.
                self.since = None;
            }
        }
    }
}

/// Read `from` to its end on a thread of its own. `sink` gets each piece as
/// it came and what of the output can be kept, secrets blanked; the second
/// comes with no first when it had only waited. The last call says so.
pub(crate) fn pipe(
    mut from: impl Read + Send + 'static,
    known: Arc<Known>,
    sink: impl FnMut(&[u8], &[u8], bool) + Send + 'static,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let shared = Mutex::new(Shared {
            stream: Stream::new(known),
            out: Vec::new(),
            sink,
            last: Instant::now(),
            since: None,
            asleep: false,
            closed: false,
        });
        let woken = Condvar::new();
        let lock = || shared.lock().unwrap_or_else(PoisonError::into_inner);
        thread::scope(|scope| {
            scope.spawn(|| {
                let mut s = lock();
                while !s.closed {
                    if s.since.is_none() {
                        s.asleep = true;
                        s = woken.wait(s).unwrap_or_else(PoisonError::into_inner);
                        s.asleep = false;
                        continue;
                    }
                    s = woken
                        .wait_timeout(s, IDLE / 5)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                    s.tick(Instant::now());
                }
            });
            // As much as a pipe holds.
            let mut buf = vec![0_u8; 64 * 1024];
            loop {
                let n = match from.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                let mut s = lock();
                let s = &mut *s;
                s.last = Instant::now();
                s.stream.feed(&buf[..n], &mut s.out);
                s.give(&buf[..n]);
                if s.asleep && s.since.is_some() {
                    woken.notify_one();
                }
            }
            let mut s = lock();
            let s = &mut *s;
            s.stream.finish(&mut s.out);
            s.closed = true;
            s.give(&[]);
            woken.notify_one();
        });
    })
}
