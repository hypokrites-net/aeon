// SPDX-License-Identifier: BSD-3-Clause
//! The options of a `bench` command. A mistake is told by the option's name.
use super::{BTreeMap, io};
use crate::wrong_words;

/// The options given, each once.
pub(super) struct Flags {
    command: String,
    given: BTreeMap<String, String>,
}

impl Flags {
    pub fn new(command: &str) -> Self {
        Self {
            command: command.to_owned(),
            given: BTreeMap::new(),
        }
    }

    pub fn add(&mut self, key: String, value: Option<String>) -> io::Result<()> {
        let value = value
            .filter(|s| {
                !s.starts_with("--")
                    && !s.trim().is_empty()
                    && s.len() <= 1024
                    && !s.chars().any(char::is_control)
            })
            .ok_or_else(|| wrong_words(format!("{key} needs a value")))?;
        if self.given.contains_key(&key) {
            return Err(wrong_words(format!("{key} is given twice")));
        }
        self.given.insert(key, value);
        Ok(())
    }

    pub fn text(&mut self, key: &str) -> Option<String> {
        self.given.remove(key)
    }

    pub fn need(&mut self, key: &str) -> io::Result<String> {
        self.text(key)
            .ok_or_else(|| wrong_words(format!("bench {} needs {key}", self.command)))
    }

    /// The value of `key` as `read` takes it; `must` says what it has to be.
    pub fn get<T>(
        &mut self,
        key: &str,
        must: &str,
        read: impl Fn(&str) -> Option<T>,
    ) -> io::Result<Option<T>> {
        self.text(key)
            .map(|v| read(&v).ok_or_else(|| wrong_words(format!("{key} {v}: must be {must}"))))
            .transpose()
    }

    /// Every option was taken.
    pub fn done(&self) -> io::Result<()> {
        match self.given.keys().next() {
            None => Ok(()),
            Some(key) => Err(wrong_words(format!(
                "bench {} has no option {key}",
                self.command
            ))),
        }
    }
}

/// A finite number of at least 0.
pub(super) fn amount(s: &str) -> Option<f64> {
    s.parse().ok().filter(|n: &f64| n.is_finite() && *n >= 0.)
}

/// A whole number from `from` to `to`.
pub(super) fn within(from: u64, to: u64) -> impl Fn(&str) -> Option<u64> {
    move |s| s.parse().ok().filter(|n| (from..=to).contains(n))
}
