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
    if cli::sweeps(args.first()) {
        aeon::scratch::sweep();
    }
    aeon::host::watch();
    cli::leave(cli::run(args))
}
