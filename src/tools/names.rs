// SPDX-License-Identifier: BSD-3-Clause
//! What the owner says about accounts: a nickname for one at a provider, and
//! which accounts of the system are theirs. It stands in [`FILE`] in the
//! state dir's settings.

use super::marks::{self, Of};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const FILE: &str = "accounts.json";
const LONGEST: usize = 24;
/// More digits in a row are a number of something.
const NUMBER: usize = 5;

/// The nickname of one account.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Name {
    tool: String,
    os_account: String,
    /// The mark of the account, where the tool states one. The name is then
    /// that account's, whichever tool and system account uses it.
    #[serde(skip_serializing_if = "Option::is_none")]
    mark: Option<String>,
    name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Names {
    names: Vec<Name>,
    /// The system accounts that count as one, by their marks.
    same: Vec<String>,
}

/// Why `name` is no nickname. It says nothing of what was typed: that may be
/// an address.
pub(crate) fn check(name: &str) -> Result<(), String> {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
    let numbers = name.split(|c: char| !c.is_ascii_digit());
    let good = (1..=LONGEST).contains(&name.len())
        && name.bytes().all(plain)
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name.bytes().any(|b| b.is_ascii_alphabetic())
        && numbers.map(str::len).all(|digits| digits <= NUMBER)
        && !marks::is(Of::System, name)
        && !marks::is(Of::Provider, name)
        && crate::secrets::blank(name) == name;
    good.then_some(()).ok_or_else(|| {
        format!(
            "a nickname is a word of your own, as codex-main: 1 to {LONGEST} letters, digits \
             and - _ . with a letter in it; no address, no number and no ID of the account"
        )
    })
}

fn file(root: &Path) -> PathBuf {
    crate::store::config(root, FILE)
}

/// An error names the file, and nothing that stands in it.
pub(super) fn load(root: &Path) -> Result<Names, String> {
    let text = match crate::bounded::read_text(&file(root), crate::bounded::STATE_MAX) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Names::default()),
        Err(_) => return Err(format!("{FILE} cannot be read")),
    };
    let mut names: Names = serde_json::from_str(&text).map_err(|_| format!("{FILE} is damaged"))?;
    names.same.retain(|a| marks::is(Of::System, a));
    Ok(names)
}

/// Change the names, one program at a time. An error does not say in which
/// folder: that has the name of the user in it.
fn change<T>(root: &Path, new: impl FnOnce(&mut Names) -> Result<T, String>) -> Result<T, String> {
    let path = file(root);
    let failed = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::WouldBlock => format!("another program changes {FILE}"),
        why => format!("{FILE} cannot be changed: {why}"),
    };
    let _one = crate::files::change(&path).map_err(failed)?;
    let mut names = load(root)?;
    let was = names.clone();
    let done = new(&mut names)?;
    if names != was {
        let text = crate::canonical::to_string(&names).map_err(|e| e.to_string())? + "\n";
        crate::files::replace(&path, text.as_bytes()).map_err(failed)?;
    }
    Ok(done)
}

impl Name {
    /// Whether it is that of the account of `tool` under `me`, which has
    /// this mark.
    fn is(&self, tool: &str, me: &str, mark: Option<&str>) -> bool {
        match (&self.mark, mark) {
            (Some(mine), Some(mark)) => mine == mark,
            (None, None) => self.tool == tool && self.os_account == me,
            _ => false,
        }
    }
}

impl Names {
    /// What the owner said; nothing when that cannot be read.
    pub fn load(root: &Path) -> Self {
        load(root).unwrap_or_default()
    }

    /// The nickname of the account that `tool` uses under the system account
    /// `me`. `mark` is that of the account, where the tool states one.
    pub fn of(&self, tool: &str, me: &str, mark: Option<&str>) -> Option<&str> {
        let mut names = self.names.iter().filter(|n| check(&n.name).is_ok());
        Some(&names.find(|n| n.is(tool, me, mark))?.name)
    }

    /// The nickname of the account with this mark.
    pub fn marked(&self, mark: &str) -> Option<&str> {
        self.of("", "", Some(mark))
    }

    /// The system account that `me` counts as.
    pub fn one<'a>(&'a self, me: &'a str) -> &'a str {
        match self.is_same(me) {
            true => &self.same[0],
            false => me,
        }
    }

    /// Whether another account at the provider of `tool` than that of `mark`
    /// has the nickname. Without a mark it may be the same account, as that
    /// of one tool under Windows and in the WSL.
    fn taken(&self, tool: &str, mark: Option<&str>, name: &str) -> bool {
        let provider = |tool: &str| {
            let cli = crate::discover::CLIS.iter().find(|c| c.name == tool);
            cli.map(|c| c.provider)
        };
        let other = |n: &Name| n.mark.as_deref().zip(mark).is_some_and(|(a, b)| a != b);
        let mut names = self.names.iter();
        names.any(|n| n.name == name && other(n) && provider(&n.tool) == provider(tool))
    }

    pub fn is_same(&self, me: &str) -> bool {
        self.same.iter().any(|a| a == me)
    }
}

/// Give the account a nickname, or take it away.
pub(super) fn set(
    root: &Path,
    tool: &str,
    me: &str,
    mark: Option<&str>,
    name: Option<&str>,
) -> Result<(), String> {
    name.map_or(Ok(()), check)?;
    change(root, |names| {
        if name.is_some_and(|name| names.taken(tool, mark, name)) {
            return Err("another account there has this nickname: choose one of its own".into());
        }
        names.names.retain(|n| !n.is(tool, me, mark));
        names.names.extend(name.map(|name| Name {
            tool: tool.into(),
            os_account: me.into(),
            mark: mark.map(str::to_owned),
            name: name.into(),
        }));
        Ok(())
    })
}

/// A tool that stated no account when it got its name states one now: the
/// name is that one's from now on, and no other's that follows.
pub(super) fn bind(root: &Path, tool: &str, me: &str, mark: &str) -> Result<(), String> {
    let open = |n: &Name| n.is(tool, me, None);
    if !load(root)?.names.iter().any(open) {
        return Ok(());
    }
    change(root, |names| {
        let mut open_names = names.names.iter().filter(|n| open(n));
        let taken = open_names.any(|n| names.taken(tool, Some(mark), &n.name));
        match taken || names.marked(mark).is_some() {
            true => names.names.retain(|n| !open(n)),
            false => {
                let open = names.names.iter_mut().filter(|n| open(n));
                open.for_each(|n| n.mark = Some(mark.into()));
            }
        }
        Ok(())
    })
}

/// Count the system account `other` and `me` as one from now on, or no more.
pub(super) fn pair(root: &Path, me: &str, other: &str, one: bool) -> Result<(), String> {
    change(root, |names| {
        names.same.retain(|a| a != other);
        if one {
            if !names.is_same(me) {
                names.same.push(me.into());
            }
            names.same.push(other.into());
        } else if names.same.len() < 2 {
            names.same.clear();
        }
        Ok(())
    })
}
