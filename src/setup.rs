// SPDX-License-Identifier: BSD-3-Clause
//! `aeon setup`: what this Aeon has and what it lacks, and one question at a
//! time for what is missing. It looks first and changes nothing. Nothing is
//! written before a question is answered, and a step that was answered is done
//! before the next one is asked, so that it can be stopped at any point. Each
//! step carries out the command that does the same without questions.
//!
//! The questions are windows on a terminal that has room for the panels
//! ([`windows`]), and lines on every other one ([`ask`]).
//!
//! It signs in to no provider, asks for none of their passwords or keys, uses
//! no network and needs no rights of an administrator.

mod ask;
mod look;
mod steps;
#[cfg(test)]
mod tests;
mod windows;

use crate::{wrong_line, wrong_words};
use ask::Terminal;
use look::World;
use std::ffi::OsString;
use std::io::{self, IsTerminal};

/// The exit code when something is missing or wrong.
const MISSING: i32 = 4;

/// `aeon setup [--check [--json]]`: what to print, what to say beside it, and
/// the exit code.
pub fn execute(args: Vec<OsString>) -> io::Result<(String, Option<String>, i32)> {
    let words: Vec<_> = args.iter().map(|word| word.to_str()).collect();
    let (check, json) = match words[..] {
        [] => (false, false),
        [Some("--check")] => (true, false),
        [Some("--check"), Some("--json")] | [Some("--json"), Some("--check")] => (true, true),
        [Some("--json")] => return Err(wrong_words("--json only goes with --check")),
        _ => return Err(wrong_line()),
    };
    let world = World::here()?;
    let asks = io::stdin().is_terminal() && io::stdout().is_terminal();
    if check || !asks {
        let look = look::look(&world);
        let text = match json {
            true => crate::canonical::text(&look.json()) + "\n",
            false => look.text(ask::width()),
        };
        let beside = (!check).then(|| {
            "the questions need a terminal, and this is none. Each line above names the command \
             that does the same"
                .to_owned()
        });
        return Ok((text, beside, if look.whole() { 0 } else { MISSING }));
    }
    // Without room, signs or a cursor for windows the questions are lines.
    let stage = crate::live::Stage::open().ok().flatten();
    let Some(mut stage) = stage else {
        ask::run(&world, &mut Terminal)?;
        return Ok((String::new(), None, 0));
    };
    let set = windows::run(&world, &mut stage);
    // The terminal is as before, and keeps the list.
    drop(stage);
    if let Some(code) = crate::live::ended() {
        std::process::exit(code);
    }
    Ok((set?.join("\n") + "\n", None, 0))
}
