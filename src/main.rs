// SPDX-License-Identifier: BSD-3-Clause
//! The program `aeon`: a command of the user, or one of the helpers that Aeon
//! starts itself.
#![deny(unsafe_code)]

mod cli;
mod completions;

use std::ffi::OsString;
use std::process;

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    // The helper of admin mode has the rights of the system: it is this
    // and nothing else, and no file, setting or variable is read for it.
    if args == [aeon::observe::helper::COMMAND] {
        process::exit(aeon::observe::helper::run().into());
    }
    // First of all: as root on somebody's ledger, write it as its owner.
    if let Err(why) = aeon::rights::enter() {
        eprintln!("Aeon: {why}");
        process::exit(1);
    }
    if args == ["--internal-build-timer"] {
        process::exit(i32::from(aeon::run::pause::timer().is_err()));
    }
    #[cfg(windows)]
    if args == ["--internal-etw-helper"] {
        if let Err(err) = aeon::run::deep::helper() {
            eprintln!("deep disabled: {err}");
            process::exit(1);
        }
        return;
    }
    // The process that has a software key: it does this one thing.
    if args.first().is_some_and(|a| a == aeon::sign::KEEPER) {
        process::exit(aeon::sign::keeper::run(args.into_iter().nth(1)));
    }
    // The live view without a window, which a relay of `aeon top` shows.
    if args.first().is_some_and(|a| a == aeon::resident::RESIDENT) {
        let look = args.get(1).and_then(|look| look.to_str());
        // It is the user's program as much as the relay is.
        aeon::host::watch();
        cli::leave(aeon::live::stay(look));
    }
    // What Windows starts at the sign-in where no service is wanted.
    if args == [aeon::service::APART] {
        process::exit(aeon::service::apart());
    }
    if cli::sweeps(args.first()) {
        aeon::scratch::sweep();
    }
    aeon::host::watch();
    cli::leave(cli::run(args))
}
