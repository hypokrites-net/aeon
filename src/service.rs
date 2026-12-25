// SPDX-License-Identifier: BSD-3-Clause
//! `aeon service`: `aeon serve` for the service manager that is there, which is
//! systemd, OpenRC or Windows. It always runs as the user whose agents it
//! starts. What only root or an administrator may do is printed and never
//! done here: Aeon asks nobody for rights, and for no password.

#[cfg_attr(windows, allow(dead_code))]
mod linux;
#[cfg_attr(windows, allow(dead_code))]
mod openrc;
#[cfg(windows)]
pub(crate) mod scm;
#[cfg_attr(windows, allow(dead_code))]
mod systemd;
#[cfg_attr(not(windows), allow(dead_code))]
mod windows;

use crate::{wrong_line, wrong_words};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::io;

/// What the entry at the sign-in of Windows starts: `aeon serve` without a
/// window, and nothing that stays.
pub const APART: &str = "--internal-serve";

const DESCRIPTION: &str = "The live view of AI coding agents, without a window";

/// What a command prints, what it says beside that, and its exit code.
pub type Told = (String, Option<String>, i32);

/// The exit code when the user has to do the rest: nothing is installed or
/// removed yet.
const BY_HAND: i32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verb {
    Print,
    Install,
    Remove,
    Status,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Ask {
    verb: Verb,
    /// It starts with the computer.
    system: bool,
    user: Option<String>,
    /// The entry at the sign-in of Windows.
    sign_in: bool,
    dry_run: bool,
}

fn ask(args: Vec<OsString>) -> io::Result<Ask> {
    let mut words = args.into_iter();
    let verb = match words.next().as_ref().and_then(|word| word.to_str()) {
        Some("print") => Verb::Print,
        Some("install") => Verb::Install,
        Some("remove") => Verb::Remove,
        Some("status") => Verb::Status,
        _ => return Err(wrong_line()),
    };
    let mut ask = Ask {
        verb,
        system: false,
        user: None,
        sign_in: false,
        dry_run: false,
    };
    while let Some(word) = words.next() {
        match word.to_str() {
            Some("--system") if !ask.system => ask.system = true,
            Some("--sign-in") if !ask.sign_in => ask.sign_in = true,
            Some("--dry-run") if !ask.dry_run => ask.dry_run = true,
            Some("--user") if ask.user.is_none() => {
                let name = words.next().and_then(|name| name.into_string().ok());
                let name = name.filter(|name| !name.is_empty() && !name.starts_with('-'));
                ask.user = Some(name.ok_or_else(|| wrong_words("--user needs a name"))?);
            }
            _ => return Err(wrong_line()),
        }
    }
    let makes = matches!(verb, Verb::Print | Verb::Install);
    let changes = matches!(verb, Verb::Install | Verb::Remove);
    if ask.user.is_some() && !(ask.system && makes) {
        return Err(wrong_words("--user goes with --system"));
    }
    if ask.sign_in && (ask.system || !makes) || ask.dry_run && !changes {
        return Err(wrong_line());
    }
    Ok(ask)
}

/// `aeon service print|install|remove|status`
pub fn execute(args: Vec<OsString>) -> io::Result<Told> {
    let ask = ask(args)?;
    if matches!(ask.verb, Verb::Install | Verb::Remove) && !ask.dry_run {
        crate::settings::by_the_owner()?;
    }
    #[cfg(windows)]
    return windows::carry_out(&ask, &windows::Here::now()?);
    #[cfg(not(windows))]
    {
        if ask.sign_in {
            return Err(wrong_words("--sign-in is for Windows"));
        }
        linux::carry_out(&ask, &linux::Here::now()?)
    }
}

/// [`APART`]: start `aeon serve` without a window, and end. The exit code.
pub fn apart() -> i32 {
    let begun = std::env::current_exe().and_then(|program| {
        let mut command = crate::quiet::command(program);
        command.arg("serve");
        // Not in the folder that Windows starts it in.
        if let Some(home) = std::env::home_dir().filter(|home| home.is_dir()) {
            command.current_dir(home);
        }
        crate::resident::begin(&mut command)
    });
    i32::from(begun.is_err())
}

/// The view is ready for windows, and a service manager that waits hears it.
pub(crate) fn ready() {
    #[cfg(windows)]
    scm::tell(scm::State::Running);
}

/// This process ends itself now, after a `fault` or because it was told to.
#[cfg_attr(not(windows), allow(unused_variables))]
pub(crate) fn ends(fault: bool) {
    #[cfg(windows)]
    scm::tell(scm::ended(fault));
}

/// A line break or another control character would end a line of a service
/// file early.
fn plain(what: &str, text: &str) -> io::Result<()> {
    match text.chars().any(char::is_control) {
        true => Err(io::Error::other(format!(
            "{what} holds a line break or another control character, which no service file takes: {}",
            text.escape_debug()
        ))),
        false => Ok(()),
    }
}

/// The line of a made file by which `aeon service remove` knows it again: the
/// hash of all other lines follows.
const SEAL: &str = "# `aeon service remove` takes this file away while it is unchanged: ";

fn hash(text: &str) -> String {
    let mut hash = Sha256::new();
    for line in text.lines().filter(|line| !line.starts_with(SEAL)) {
        hash.update(line.as_bytes());
        hash.update(b"\n");
    }
    let hash = hash.finalize();
    hash[..16].iter().map(|b| format!("{b:02x}")).collect()
}

/// Fill in the hash in the line [`SEAL`] of a text.
fn sealed(text: &str) -> String {
    text.replacen(SEAL, &format!("{SEAL}{}", hash(text)), 1)
}

/// Whose a file is that stands where one of ours would.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Whose {
    Nobodys,
    /// Made here, and as it was made.
    Ours,
    /// Made here, and changed since.
    Changed,
    Others,
}

fn whose(text: Option<&str>) -> Whose {
    let Some(text) = text else {
        return Whose::Nobodys;
    };
    match text.lines().find_map(|line| line.strip_prefix(SEAL)) {
        None => Whose::Others,
        Some(seal) if seal == hash(text) => Whose::Ours,
        Some(_) => Whose::Changed,
    }
}

#[cfg(test)]
mod tests;
