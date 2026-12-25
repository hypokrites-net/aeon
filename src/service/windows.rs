// SPDX-License-Identifier: BSD-3-Clause
//! Windows: a service that every account gets for itself at its sign-in, one
//! with an account that the user sets in Windows' own dialog, or an entry that
//! starts Aeon at the sign-in. The first two are steps for an administrator;
//! only the entry is made here, as it needs no rights.
use super::{APART, Ask, BY_HAND, Told, Verb, plain};
use std::io;

pub(super) const NAME: &str = "Aeon";
const FOR_ALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Windows starts no longer line than this from there.
const LONGEST: usize = 260;

/// A service in a process of its own, and one that every account gets.
pub(super) const OWN: u32 = 0x10;
pub(super) const PER_USER: u32 = 0x50;

/// The entries that Windows starts at the sign-in of this account.
pub(super) trait Entries {
    fn read(&self) -> io::Result<Option<String>>;
    fn write(&self, line: &str) -> io::Result<()>;
    fn delete(&self) -> io::Result<()>;
}

/// The service as Windows has it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Found {
    pub kind: u32,
    pub command: String,
    /// It runs, for this account.
    pub runs: bool,
    /// Since then, where Windows says.
    pub since: Option<String>,
}

pub(super) struct Here {
    pub program: String,
    /// As Windows' own dialog takes it, with the domain or a dot before it.
    pub account: String,
    pub entries: Box<dyn Entries>,
    pub service: io::Result<Option<Found>>,
    /// Since when `aeon serve` runs for the state dir, when it does.
    pub serves: Option<String>,
    pub elsewhere: bool,
}

impl Here {
    #[cfg(windows)]
    pub fn now() -> io::Result<Self> {
        let program = std::env::current_exe()?.into_os_string().into_string();
        let program = program.map_err(|_| io::Error::other("the path of this program is odd"))?;
        let set = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        let name = set("USERNAME").unwrap_or_else(|| "NAME".into());
        // Without a domain the name of the computer stands there.
        let domain =
            set("USERDOMAIN").filter(|domain| set("COMPUTERNAME").as_ref() != Some(domain));
        Ok(Self {
            program: program.trim_start_matches(r"\\?\").to_owned(),
            account: full(&name, domain.as_deref()),
            entries: Box::new(super::scm::Run),
            service: super::scm::found(),
            serves: super::scm::serves(),
            elsewhere: set("AEON_HISTORY_DIR").is_some(),
        })
    }
}

/// The name of an account with where it is from. None: this computer.
pub(super) fn full(name: &str, domain: Option<&str>) -> String {
    match name.contains(['\\', '@']) {
        true => name.into(),
        false => format!(r"{}\{name}", domain.unwrap_or(".")),
    }
}

/// The command line that starts the program with a word. Windows itself puts
/// the value of a variable in the place of `%NAME%` there, and has no way to
/// say that a percent sign is one.
fn command(program: &str, word: &str) -> io::Result<String> {
    plain("the path of this program", program)?;
    if program.matches('%').count() > 1 || program.contains('"') {
        return Err(io::Error::other(format!(
            "Windows would read what stands between two % signs in {program} as the name of a variable: put Aeon in another folder first (`aeon install --to DIR`)"
        )));
    }
    Ok(format!("\"{program}\" {word}"))
}

/// Whether a command line is one that this module makes, for whatever place
/// of the program.
fn ours(line: &str, word: &str) -> bool {
    let rest = line.strip_prefix('"').and_then(|l| l.split_once('"'));
    rest.is_some_and(|(program, rest)| {
        let name = program.rsplit(['\\', '/']).next().unwrap_or_default();
        name.eq_ignore_ascii_case("aeon.exe") && rest.strip_prefix(' ') == Some(word)
    })
}

/// A text of PowerShell, which takes the bent quotes for straight ones.
fn quoted(text: &str) -> String {
    let twice = |c: char| match c {
        '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}' => format!("{c}{c}"),
        c => c.to_string(),
    };
    format!("'{}'", text.chars().map(twice).collect::<String>())
}

/// What makes the service. After `--%` PowerShell passes a line on as it is,
/// in every version of it. `more`: how it starts, and as whom.
fn create(program: &str, kind: &str, more: &str) -> io::Result<String> {
    let line = command(program, "serve")?.replace('"', "\\\"");
    let description = super::DESCRIPTION;
    Ok(format!(
        "\
sc.exe --% create {NAME} type= {kind} {more} binPath= \"{line}\" DisplayName= \"{NAME}\"
sc.exe --% description {NAME} \"{description}\"
sc.exe --% failure {NAME} reset= 3600 actions= restart/5000/restart/60000/restart/300000
sc.exe --% failureflag {NAME} 1
"
    ))
}

const HEAD: &str = "# In PowerShell as administrator:\n";

fn steps(ask: &Ask, here: &Here) -> io::Result<String> {
    let program = &here.program;
    let mut out = match (ask.sign_in, ask.system) {
        (true, _) => format!(
            "# In PowerShell of your own:\nSet-ItemProperty -Path {} -Name {NAME} -Value {}\n# Windows starts Aeon at your next sign-in. A window may show for a moment.\n",
            quoted(&format!(r"HKCU:\{FOR_ALL}")),
            quoted(&entry(program)?),
        ),
        (false, false) => {
            let create = create(program, "userown", "start= auto")?;
            format!(
                "\
# This is for every account of this computer. If others sign in here, too, first
# put Aeon where only an administrator can change it, and start this command
# from there: otherwise they would run a program that you can change.
#   aeon install --to \"$env:ProgramFiles\\Aeon\"
{HEAD}{create}# Windows makes every account that signs in a service of its own from this, which
# runs as that account and ends when it signs out. Yours begins at your next
# sign-in: `aeon service status` says so.
# Without an administrator: aeon service install --sign-in
"
            )
        }
        (false, true) => {
            // Without a word of the account Windows takes the system's, which
            // may do all. This one may do next to nothing.
            let more = r#"start= disabled obj= "NT AUTHORITY\LocalService""#;
            let create = create(program, "own", more)?;
            let account = match &ask.user {
                Some(name) => full(name, None),
                None => here.account.clone(),
            };
            plain("the name of the account", &account)?;
            format!(
                "\
{HEAD}{create}services.msc
# In the window that opens, in the properties of {NAME}:
#  1. Log On: This account, {account}, and its password. You give it to Windows
#     alone: Aeon never asks for it. Until then the service has an account that
#     sees none of your agents.
#  2. General: the startup type Automatic (Delayed Start), then Apply.
#  3. Start.
# The account must not be an administrator: Windows gives a service all rights
# of its account, and with those Aeon refuses to serve.
"
            )
        }
    };
    if here.elsewhere {
        out += "# AEON_HISTORY_DIR of this window is not the service's when it is set here alone:\n# name the folder in the settings file, which holds for both.\n";
    }
    Ok(out)
}

fn entry(program: &str) -> io::Result<String> {
    let line = command(program, APART)?;
    match line.encode_utf16().count() > LONGEST {
        true => Err(io::Error::other(format!(
            "Windows starts no command of more than {LONGEST} characters at the sign-in: put Aeon in another folder first (`aeon install --to DIR`)"
        ))),
        false => Ok(line),
    }
}

pub(super) fn carry_out(ask: &Ask, here: &Here) -> io::Result<Told> {
    match ask.verb {
        Verb::Print => Ok((steps(ask, here)?, None, 0)),
        Verb::Status => status(ask, here).map(|said| (said + "\n", None, 0)),
        Verb::Remove => remove(ask, here),
        Verb::Install => install(ask, here),
    }
}

const DRY: &str = "nothing is done: this is what it would be";

fn install(ask: &Ask, here: &Here) -> io::Result<Told> {
    let steps = steps(ask, here)?;
    let entry = here.entries.read()?;
    if ask.sign_in {
        let old = entry.as_deref();
        if old.is_some_and(|old| !ours(old, APART)) {
            return Err(io::Error::other(format!(
                "an entry {NAME} is there and not from `aeon service`: nothing is done"
            )));
        }
        if let Ok(Some(_)) = &here.service {
            return Err(io::Error::other(
                "the service is installed: it starts Aeon already. Nothing is done",
            ));
        }
        if ask.dry_run {
            return Ok((steps, Some(DRY.into()), 0));
        }
        here.entries.write(&self::entry(&here.program)?)?;
        let said = "installed: Aeon starts at your next sign-in\n";
        return Ok((said.into(), None, 0));
    }
    if let Ok(Some(found)) = &here.service {
        return Err(io::Error::other(match ours(&found.command, "serve") {
            true => {
                "the service is installed already: nothing is done. `aeon service remove` says how it goes"
            }
            false => "a service Aeon is there and not from `aeon service`: nothing is done",
        }));
    }
    let mut said = match ask.dry_run {
        true => DRY.to_owned(),
        false => "nothing is installed yet: only an administrator may do this".into(),
    };
    if entry.is_some_and(|line| ours(&line, APART)) {
        said +=
            "\nthe entry at your sign-in is not needed then: `aeon service remove` takes it away";
    }
    let code = if ask.dry_run { 0 } else { BY_HAND };
    Ok((steps, Some(said), code))
}

fn remove(ask: &Ask, here: &Here) -> io::Result<Told> {
    let (mut out, mut said, mut code) = (String::new(), Vec::new(), 0);
    // Before anything is taken away.
    let service = services(here)?;
    match here.entries.read()? {
        // It is not a service of the computer.
        Some(_) if ask.system => {}
        Some(line) if !ours(&line, APART) => {
            said.push(format!(
                "the entry {NAME} at your sign-in is not as `aeon service` made it, and stays"
            ));
        }
        Some(_) if ask.dry_run => {
            out += &format!(
                "# In PowerShell of your own:\nRemove-ItemProperty -Path {} -Name {NAME}\n",
                quoted(&format!(r"HKCU:\{FOR_ALL}"))
            );
        }
        Some(_) => {
            here.entries.delete()?;
            out += "removed: Aeon does not start at your sign-in any more\n";
        }
        None => {}
    }
    match service {
        Some(found) if !ours(&found.command, "serve") => {
            said.push(format!(
                "the service {NAME} is not as `aeon service` made it, and stays"
            ));
        }
        Some(_) => {
            out += &format!("{HEAD}sc.exe stop {NAME}\nsc.exe delete {NAME}\n");
            out += "# What runs for an account that is signed in ends when that signs out.\n";
            if !ask.dry_run {
                said.push(
                    "the service is not taken away yet: only an administrator may do this".into(),
                );
                code = BY_HAND;
            }
        }
        None => {}
    }
    if ask.dry_run && !out.is_empty() {
        said.insert(0, DRY.into());
    }
    if out.is_empty() && said.is_empty() {
        out = "not installed\n".into();
    }
    Ok((out, (!said.is_empty()).then(|| said.join("\n")), code))
}

fn services(here: &Here) -> io::Result<Option<&Found>> {
    let found = here.service.as_ref();
    let found = found.map_err(|e| io::Error::new(e.kind(), format!("the services: {e}")))?;
    Ok(found.as_ref())
}

/// With `--system` only what starts with the computer counts.
fn status(ask: &Ask, here: &Here) -> io::Result<String> {
    let since = |time: &Option<String>| match time {
        Some(time) => format!("running since {time}"),
        None => "running".into(),
    };
    let per_user = |found: &Found| found.kind & PER_USER == PER_USER;
    let found = services(here)?.filter(|found| !(ask.system && per_user(found)));
    if let Some(found) = found {
        let whose = match per_user(found) {
            true => "as a service of each account that signs in",
            false => "as a service of the computer",
        };
        let runs = match found.runs {
            true => since(&found.since),
            false => "not running".into(),
        };
        return Ok(format!("installed and {runs}, by Windows, {whose}"));
    }
    let entry = match ask.system {
        true => None,
        false => here.entries.read()?,
    };
    if !entry.is_some_and(|line| ours(&line, APART)) {
        return Ok("not installed".into());
    }
    let runs = match &here.serves {
        Some(_) => since(&here.serves),
        None => "not running".into(),
    };
    Ok(format!(
        "installed and {runs}, by the entry at your sign-in"
    ))
}

#[cfg(windows)]
pub(super) fn run_key() -> Vec<u16> {
    crate::sign::windows::wide(FOR_ALL)
}
