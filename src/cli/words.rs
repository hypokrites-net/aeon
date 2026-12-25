// SPDX-License-Identifier: BSD-3-Clause
//! The words of a command line, as the help says they may stand.

use super::{CliError, usage, wrong};
use crate::completions;
use std::ffi::OsString;
use std::path::PathBuf;

/// The options may stand in any order. Of one that is given again the last
/// counts, unless the command asks for [`Words::once`].
pub struct Words {
    /// What is no option, without the action of the command.
    pub plain: Vec<OsString>,
    pub options: Vec<(&'static str, Option<OsString>)>,
    /// The command after `--`.
    pub child: Option<Vec<OsString>>,
}

impl Words {
    pub fn read(name: &str, args: &[OsString]) -> Result<Self, CliError> {
        let (plain, options, child) = completions::read(name, args).map_err(usage)?;
        Ok(Self {
            plain,
            options,
            child,
        })
    }

    pub fn on(&self, flag: &str) -> bool {
        self.options.iter().any(|(f, _)| *f == flag)
    }

    pub fn all(&self, flag: &str) -> impl DoubleEndedIterator<Item = &OsString> {
        let of = self.options.iter().filter(move |(f, _)| *f == flag);
        of.filter_map(|(_, value)| value.as_ref())
    }

    pub fn path(&self, flag: &str) -> Option<PathBuf> {
        self.all(flag).next_back().map(PathBuf::from)
    }

    /// The state dir, or the one that is named.
    pub fn root(&self) -> PathBuf {
        let root = self.path("--root");
        root.unwrap_or_else(aeon::store::default_root)
    }

    pub fn text(&self, flag: &str) -> Result<Option<String>, CliError> {
        let last = self.all(flag).next_back();
        last.map(|value| text(flag, value)).transpose()
    }

    pub fn need(&self, flag: &str) -> Result<String, CliError> {
        self.text(flag)?
            .ok_or_else(|| usage(format!("missing {flag}")))
    }

    /// A value that has to be a `what`.
    pub fn parsed<T: std::str::FromStr>(
        &self,
        flag: &str,
        what: &str,
        good: impl Fn(&T) -> bool,
    ) -> Result<Option<T>, CliError> {
        let Some(text) = self.text(flag)? else {
            return Ok(None);
        };
        let value = text.parse().ok().filter(good);
        value
            .map(Some)
            .ok_or_else(|| usage(format!("{flag} needs {what}")))
    }

    /// Only options, each at most once.
    pub fn once(&self) -> Result<(), CliError> {
        self.bare()?;
        let mut flags: Vec<_> = self.options.iter().map(|(flag, _)| flag).collect();
        flags.sort_unstable();
        match flags.windows(2).find(|two| two[0] == two[1]) {
            Some(two) => Err(usage(format!("{} is given twice", two[0]))),
            None => Ok(()),
        }
    }

    /// Only options.
    pub fn bare(&self) -> Result<(), CliError> {
        self.plain.is_empty().then_some(()).ok_or_else(wrong)
    }

    /// `flag` stands with no other options than these.
    pub fn only(&self, flag: &str, with: &[&str]) -> Result<(), CliError> {
        let mut others = self.options.iter().filter(|(f, _)| *f != flag);
        match others.all(|(f, _)| with.contains(f)) && self.child.is_none() {
            true => Ok(()),
            false => Err(usage(format!("{flag} only goes with {}", with.join(", ")))),
        }
    }

    /// The one word that is no option.
    pub fn one(&self) -> Result<String, CliError> {
        match &self.plain[..] {
            [word] => word.clone().into_string().map_err(|_| wrong()),
            _ => Err(wrong()),
        }
    }
}

/// A value as a text. One that looks like an option is a value left out.
pub fn text(flag: &str, value: &OsString) -> Result<String, CliError> {
    let text = value.to_string_lossy();
    match text.starts_with("--") {
        true => Err(usage(format!("{flag} needs a value"))),
        false => Ok(text.into_owned()),
    }
}
