// SPDX-License-Identifier: BSD-3-Clause
//! Keys, tokens and passwords are blanked before Aeon keeps or hands on what
//! a run printed, its command line or a part of either. Hiding too much is
//! the safe side here. It is a net with holes: a secret that nothing names
//! and that does not read as one passes.
//!
//! [`scan`] says what a secret is, [`stream`] finds them in an output as it
//! comes.
mod scan;
mod stream;

pub(crate) use stream::{Stream, pipe, position};

use std::io::{self, Read, Write};
use std::sync::{Arc, PoisonError, RwLock};

const HIDDEN: &str = "[redacted]";

/// Texts that are secret whatever they look like: what the environment holds
/// under a telling name. Kept in memory alone, and never shown.
#[derive(Default)]
pub(crate) struct Known {
    /// The longest first, so that no rest of one is left.
    values: Vec<Vec<u8>>,
    /// The two bytes each starts with, one bit per pair.
    pairs: Vec<u64>,
}

impl Known {
    pub(crate) fn from(vars: impl IntoIterator<Item = (String, String)>) -> Self {
        let mut values = Vec::new();
        let mut add = |value: &str| {
            for line in value.lines().map(str::trim).filter(|l| l.len() >= 6) {
                if line.starts_with("-----") {
                    continue;
                }
                values.push(line.as_bytes().to_vec());
                // As JSON writes it.
                let json = serde_json::to_string(line).unwrap_or_default();
                values.push(json.trim_matches('"').as_bytes().to_vec());
            }
        };
        for (name, value) in vars {
            if scan::telling(&name, &value) {
                add(&value);
            } else if let Some((_, rest)) = value.split_once("://")
                && let Some((user, _)) = rest.split_once('@')
                && let Some((_, password)) = user.split_once(':')
                && !password.contains('/')
            {
                add(password);
            }
        }
        values.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
        values.dedup();
        let mut pairs = vec![0; if values.is_empty() { 0 } else { 1024 }];
        for v in &values {
            let pair = usize::from(v[0]) << 8 | usize::from(v[1]);
            pairs[pair / 64] |= 1 << (pair % 64);
        }
        Self { values, pairs }
    }

    /// Put every place of one in `text` into `found`.
    fn find(&self, text: &[u8], found: &mut Vec<std::ops::Range<usize>>) {
        if self.values.is_empty() {
            return;
        }
        let mut skip = 0;
        for (i, two) in text.windows(2).enumerate() {
            let pair = usize::from(two[0]) << 8 | usize::from(two[1]);
            if self.pairs[pair / 64] >> (pair % 64) & 1 == 0 || i < skip {
                continue;
            }
            if let Some(v) = self.values.iter().find(|v| text[i..].starts_with(v)) {
                skip = i + v.len();
                found.push(i..skip);
            }
        }
    }

    fn longest(&self) -> usize {
        self.values.first().map_or(0, Vec::len)
    }
}

static KNOWN: RwLock<Option<Arc<Known>>> = RwLock::new(None);

/// From here on what this process's environment holds under a telling name is
/// blanked too: a run gets the same environment.
pub(crate) fn learn_environment() {
    let text = |s: std::ffi::OsString| s.to_string_lossy().into_owned();
    let vars = std::env::vars_os().map(|(n, v)| (text(n), text(v)));
    let known = Arc::new(Known::from(vars));
    *KNOWN.write().unwrap_or_else(PoisonError::into_inner) = Some(known);
}

pub(crate) fn known() -> Arc<Known> {
    let known = KNOWN.read().unwrap_or_else(PoisonError::into_inner);
    known.clone().unwrap_or_default()
}

/// `bytes` without anything that is, or looks like, a secret. What is not
/// UTF-8 stays as it is.
pub(crate) fn blank_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut stream = Stream::new(known());
    let mut out = Vec::with_capacity(bytes.len());
    stream.feed(bytes, &mut out);
    stream.finish(&mut out);
    out
}

/// Copy `from` to `to`, secrets blanked, and say how many there were.
pub(crate) fn copy(from: &mut impl Read, to: &mut impl Write) -> io::Result<u64> {
    let mut stream = Stream::new(known());
    let (mut buf, mut out) = (vec![0; 64 * 1024], Vec::new());
    loop {
        let n = match from.read(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        stream.feed(&buf[..n], &mut out);
        if n == 0 {
            stream.finish(&mut out);
        }
        to.write_all(&out)?;
        out.clear();
        if n == 0 {
            return Ok(stream.count);
        }
    }
}

/// `text` without anything that is, or looks like, a secret.
pub fn blank(text: &str) -> String {
    String::from_utf8_lossy(&blank_bytes(text.as_bytes())).into_owned()
}

/// The words of a command: the word after `--api-key` and its like is blanked
/// as well as what every word itself holds.
pub fn args<S: AsRef<str>>(words: &[S]) -> Vec<String> {
    let mut before = "";
    words
        .iter()
        .map(|word| {
            let word = word.as_ref();
            let flag = std::mem::replace(&mut before, word);
            if !word.starts_with("--") && scan::follows(flag, word) {
                HIDDEN.to_owned()
            } else {
                blank(word)
            }
        })
        .collect()
}

/// The last `max` bytes of `bytes`, whole lines where possible. Secrets are
/// blanked before the cut, so that no half of one is left at the start.
pub fn tail(bytes: &[u8], max: usize) -> String {
    const LOOK: usize = 8;
    let from = bytes.len().saturating_sub(max * LOOK);
    let mut part = &bytes[from..];
    if from > 0 {
        // The first line is cut: what it starts with cannot be judged.
        part = match part.iter().position(|b| *b == b'\n') {
            Some(i) => &part[i + 1..],
            None => return format!("[a line of more than {} bytes]", max * LOOK),
        };
    }
    let text = blank(&String::from_utf8_lossy(part));
    if text.len() <= max {
        return text;
    }
    let mut at = text.len() - max;
    while !text.is_char_boundary(at) {
        at += 1;
    }
    match text[at..].find('\n') {
        Some(i) if at + i + 1 < text.len() => text[at + i + 1..].to_owned(),
        _ => text[at..].to_owned(),
    }
}

#[cfg(test)]
mod tests;
