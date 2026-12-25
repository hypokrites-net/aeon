// SPDX-License-Identifier: BSD-3-Clause
//! The unit of systemd: the user's own, or one that starts with the computer.
use super::linux::{Account, File, Here, Plan, path};
use super::{SEAL, sealed};
use std::io;

const UNIT: &str = "aeon.service";
const SYSTEM: &str = "/etc/systemd/system/aeon.service";

/// A value of a unit: in quotes, and with nothing that systemd reads as more
/// than it is. A dollar sign is only one in the arguments of a command, and
/// neither the program nor `Environment=` is that.
///
/// systemd takes no program with a quote or a backslash in its path, however it
/// is written: a shell starts such a one, by a name in its environment.
fn value(text: &str) -> String {
    let text = text.replace('\\', r"\\").replace('"', "\\\"");
    format!("\"{}\"", text.replace('%', "%%"))
}

fn unit(here: &Here, own: &Account, system: bool) -> String {
    let edit = match system {
        true => "sudo systemctl edit aeon.service",
        false => "systemctl --user edit aeon.service",
    };
    let (after, user, wanted) = match system {
        true => (
            "After=network.target remote-fs.target\n",
            format!("User={}\n", own.name.replace('%', "%%")),
            "multi-user.target",
        ),
        false => ("", String::new(), "default.target"),
    };
    let (program, named) = match here.program.contains(['\'', '"', '\\', '$']) {
        true => {
            let named = value(&format!("aeon_program={}", here.program));
            let shell = r#"/bin/sh -c 'exec "$$aeon_program" serve'"#;
            (shell.to_owned(), format!("Environment={named}\n"))
        }
        false => (format!("{} serve", value(&here.program)), String::new()),
    };
    let home = value(&format!("HOME={}", own.home));
    let path = value(&format!("PATH={}", path(&here.program, &own.home)));
    let description = super::DESCRIPTION;
    sealed(&format!(
        "\
# Aeon as a service: `aeon top` shows it.
# To change something, leave this file and use `{edit}`.
{SEAL}
[Unit]
Description=Aeon: {description}
{after}# No number of restarts is too many: the wait between them grows.
StartLimitIntervalSec=0

[Service]
Type=exec
{user}ExecStart={program}
{named}WorkingDirectory=~
Environment={home}
# Where Aeon looks for the programs of the agents.
Environment={path}
# After a fault only, and each time a little later, up to five minutes. An
# older systemd than 254 does not know the last two and always waits 5 seconds.
Restart=on-failure
RestartSec=5
RestartSteps=6
RestartMaxDelaySec=300
# Aeon is gone within 5 seconds. Runs that it woke go on: they are not stopped
# with it.
KillMode=process
TimeoutStopSec=15
# A run that the kernel ends for its memory does not end Aeon.
OOMPolicy=continue
# No memory of a crashed program, which may hold keys, on the disk. What locks
# Aeon in further would lock the agents in, too: they build, sign in and write
# where you let them.
LimitCORE=0:infinity

[Install]
WantedBy={wanted}
"
    ))
}

/// The folder of the user's own units: where the user's manager looks, which has
/// not seen what this shell sets.
fn folder(here: &Here, home: &str) -> String {
    let usual = format!("{home}/.config/systemd/user");
    let asked = format!("{}/systemd/user", here.config);
    if asked == usual {
        return usual;
    }
    let looks = here.hear(&["systemctl", "--user", "show", "--property=UnitPath"]);
    match looks.is_ok_and(|(good, said)| good && said.contains(&asked)) {
        true => asked,
        false => usual,
    }
}

/// Whether the user's services go on when nobody is signed in. None: systemd
/// does not say.
fn lingers(here: &Here, own: &Account) -> Option<bool> {
    let asked = here.hear(&["loginctl", "show-user", &own.name, "--property=Linger"]);
    match asked.ok()? {
        (true, said) if said == "Linger=yes" => Some(true),
        (true, said) if said == "Linger=no" => Some(false),
        _ => None,
    }
}

const LINGER: &str = "It ends when you sign out and starts when you sign in. To let it go on, and start with the computer: loginctl enable-linger";

pub(super) fn plan(here: &Here, own: &Account, system: bool) -> Plan {
    let path = match system {
        true => SYSTEM.to_owned(),
        false => format!("{}/{UNIT}", folder(here, &own.home)),
    };
    let mut notes = Vec::new();
    if system {
        notes.push(format!(
            "The account {} must be able to start {}",
            own.name, here.program
        ));
    } else if lingers(here, own) != Some(true) {
        notes.push(LINGER.into());
    }
    let (begin, again, end, after) = match system {
        true => (
            vec![
                vec!["systemctl", "daemon-reload"],
                vec!["systemctl", "enable", "--now", UNIT],
            ],
            vec!["systemctl", "restart", UNIT],
            vec![vec!["systemctl", "disable", "--now", UNIT]],
            vec![vec!["systemctl", "daemon-reload"]],
        ),
        false => (
            vec![
                vec!["systemctl", "--user", "daemon-reload"],
                vec!["systemctl", "--user", "enable", "--now", UNIT],
            ],
            vec!["systemctl", "--user", "restart", UNIT],
            vec![vec!["systemctl", "--user", "disable", "--now", UNIT]],
            vec![vec!["systemctl", "--user", "daemon-reload"]],
        ),
    };
    Plan {
        root: system,
        folders: Vec::new(),
        files: vec![File {
            path,
            text: unit(here, own, system),
            program: false,
            settings: false,
        }],
        begin,
        again,
        end,
        after,
        notes,
    }
}

/// One line on the service. None: it is not installed.
pub(super) fn status(here: &Here, system: bool) -> io::Result<Option<String>> {
    let mut words = vec!["systemctl"];
    if !system {
        words.push("--user");
    }
    words.extend([
        "show",
        UNIT,
        "--property=LoadState,ActiveState,ActiveEnterTimestamp,UnitFileState",
    ]);
    let (good, said) = here.hear(&words)?;
    if !good {
        // Without a session there is no manager of the user's own services.
        return match !system
            && !here
                .at(&format!("{}/{UNIT}", folder(here, &here.me.home)))
                .exists()
        {
            true => Ok(None),
            false => Err(io::Error::other(format!("{}: {said}", words.join(" ")))),
        };
    }
    let of = |name: &str| {
        let mut all = said.lines().filter_map(|line| line.split_once('='));
        all.find(|(key, _)| *key == name).map_or("", |(_, v)| v)
    };
    if matches!(of("LoadState"), "" | "not-found") {
        return Ok(None);
    }
    let whose = match system {
        true => "systemd, as a service of the computer",
        false => "systemd, as your own service",
    };
    let since = match of("ActiveEnterTimestamp") {
        "" => String::new(),
        time => format!(" since {time}"),
    };
    let runs = match of("ActiveState") {
        "active" => format!("running{since}"),
        "activating" => "not running: it is about to start".into(),
        "failed" => "not running: it failed".into(),
        other => format!("not running ({other})"),
    };
    let starts = match of("UnitFileState") {
        "enabled" => "",
        _ => "; it does not start by itself",
    };
    Ok(Some(format!("installed and {runs}, by {whose}{starts}")))
}
