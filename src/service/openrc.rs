// SPDX-License-Identifier: BSD-3-Clause
//! The script of OpenRC and its file of settings: a service of the computer,
//! or the user's own where this OpenRC has such.
use super::linux::{Account, File, Here, Plan, path};
use super::{SEAL, sealed};
use std::io;

const NAME: &str = "aeon";

/// A value of a shell file, always in quotes.
fn value(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The program stands here and not in the settings: those stay as they are when
/// another Aeon is installed. Pasted into a shell a tab would be lost, so there
/// is none.
///
/// OpenRC puts `command` and `command_args` together and has the shell read
/// them once more, so a path with a space would fall apart there. The program,
/// its home and its path go through the environment under names of their own
/// instead: a PATH with folders of the user is never that of root's shell.
fn script(program: &str, system: bool) -> String {
    let (settings, user, start) = match system {
        true => (
            "/etc/conf.d/aeon",
            "command_user=\"${aeon_user}\"\n: \"${error_log:=/var/log/aeon.log}\"\n",
            r#"
depend() {
    need localmount
    use net dns logger
    after bootmisc netmount
}

start_pre() {
    case "$(id -u "${aeon_user%%:*}" 2>/dev/null)" in
    ''|0)
        eerror "aeon_user in /etc/conf.d/aeon has to be an account that is there, and not root"
        return 1
        ;;
    esac
    checkpath --file --owner "${aeon_user}" --mode 0640 "${error_log}"
}
"#,
        ),
        false => ("conf.d/aeon beside this folder", "", ""),
    };
    let description = super::DESCRIPTION;
    let program = value(program);
    sealed(&format!(
        r#"#!/sbin/openrc-run
# Aeon as a service: `aeon top` shows it.
# To change something, leave this file and use {settings}.
{SEAL}

name="Aeon"
description="{description}"
supervisor="supervise-daemon"
aeon_program={program}
export aeon_program aeon_home aeon_path
command="/bin/sh"
command_args="-c 'export HOME=\"\$aeon_home\" PATH=\"\$aeon_path\"; cd; exec \"\$aeon_program\" serve'"
{user}
# However often it ends it is started again, each time a little later where
# this OpenRC knows the step and the cap. The settings may say otherwise.
: "${{respawn_max:=0}}"
: "${{respawn_delay:=5}}"
: "${{respawn_delay_step:=30}}"
: "${{respawn_delay_cap:=300}}"
# Aeon is gone within 5 seconds.
: "${{retry:=TERM/15/KILL/5}}"
{start}"#
    ))
}

fn settings(here: &Here, own: &Account, system: bool) -> String {
    let user = match system {
        true => format!(
            "# The account whose agents Aeon shows. Never root.\naeon_user={}\n",
            value(&own.name)
        ),
        false => String::new(),
    };
    let home = value(&own.home);
    let path = value(&path(&here.program, &own.home));
    sealed(&format!(
        "\
# The settings of the service aeon. This file is yours to change.
{SEAL}
{user}aeon_home={home}
# Where Aeon looks for the programs of the agents.
aeon_path={path}
# Runs that Aeon woke go on when it is stopped.
rc_cgroup_cleanup=\"NO\"
"
    ))
}

/// Whether this OpenRC has services of a user.
fn has_own(here: &Here) -> bool {
    let asked = here.hear(&["rc-service", "--user", "--list"]);
    asked.is_ok_and(|(good, _)| good)
}

pub(super) fn plan(here: &Here, own: &Account, system: bool) -> io::Result<Plan> {
    // The name is read by a shell of root as part of a command.
    let good = |c: char| c.is_alphanumeric() || "._-".contains(c);
    if system && !own.name.chars().all(good) {
        return Err(io::Error::other(format!(
            "OpenRC cannot take the name of the account {}",
            own.name
        )));
    }
    if !system && !has_own(here) {
        return Err(io::Error::other(
            "this OpenRC has no services of a user, or none in this session: `aeon service install --system` prints what root does for one that runs as you",
        ));
    }
    let (services, confs) = match system {
        true => ("/etc/init.d".to_owned(), "/etc/conf.d".to_owned()),
        false => {
            let rc = format!("{}/rc", here.config);
            (format!("{rc}/init.d"), format!("{rc}/conf.d"))
        }
    };
    let (folders, begin, again, end) = match system {
        true => (
            Vec::new(),
            vec![
                vec!["rc-update", "add", NAME, "default"],
                vec!["rc-service", NAME, "start"],
            ],
            vec!["rc-service", NAME, "restart"],
            vec![
                vec!["rc-service", NAME, "stop"],
                vec!["rc-update", "del", NAME, "default"],
            ],
        ),
        false => (
            vec![format!("{}/rc/runlevels/default", here.config)],
            vec![
                vec!["rc-update", "--user", "add", NAME, "default"],
                vec!["rc-service", "--user", NAME, "start"],
            ],
            vec!["rc-service", "--user", NAME, "restart"],
            vec![
                vec!["rc-service", "--user", NAME, "stop"],
                vec!["rc-update", "--user", "del", NAME, "default"],
            ],
        ),
    };
    let notes = match system {
        true => vec![format!(
            "The account {} must be able to start {}",
            own.name, here.program
        )],
        false => vec![
            "OpenRC starts it with your other services, at your sign-in or with the computer: its user guide says how that is set".into(),
        ],
    };
    Ok(Plan {
        root: system,
        folders,
        files: vec![
            File {
                path: format!("{services}/{NAME}"),
                text: script(&here.program, system),
                program: true,
                settings: false,
            },
            File {
                path: format!("{confs}/{NAME}"),
                text: settings(here, own, system),
                program: false,
                settings: true,
            },
        ],
        begin,
        again,
        end,
        after: Vec::new(),
        notes,
    })
}

/// One line on the service. None: it is not installed.
pub(super) fn status(here: &Here, system: bool) -> io::Result<Option<String>> {
    let (file, words, whose, run) = match system {
        true => (
            format!("/etc/init.d/{NAME}"),
            vec!["rc-service", NAME, "status"],
            "OpenRC, as a service of the computer",
            Some("/run".to_owned()),
        ),
        false => (
            format!("{}/rc/init.d/{NAME}", here.config),
            vec!["rc-service", "--user", NAME, "status"],
            "OpenRC, as your own service",
            here.runtime.clone(),
        ),
    };
    if !here.at(&file).exists() {
        return Ok(None);
    }
    let (runs, _) = here.hear(&words)?;
    // The supervisor writes there when it last started the program.
    let since = run.map(|run| here.at(&format!("{run}/openrc/options/{NAME}/start_time")));
    let since = since.and_then(|file| std::fs::read_to_string(file).ok());
    let since = since.map(|time| time.trim().to_owned());
    let runs = match (runs, since.filter(|time| !time.is_empty())) {
        (false, _) => "not running".to_owned(),
        (true, Some(time)) => format!("running since {time}"),
        (true, None) => "running (OpenRC does not say since when)".into(),
    };
    Ok(Some(format!("installed and {runs}, by {whose}")))
}
