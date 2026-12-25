// SPDX-License-Identifier: BSD-3-Clause
//! The commands that act on a task are off until they have been tested.
use std::path::Path;
use std::process::{Command, Output};

const ACTS: [&[&str]; 6] = [
    &["freeze", "none"],
    &["resume", "none"],
    &["halt", "none"],
    &["slow", "none"],
    &["slow", "--off", "none"],
    &["priority", "none", "low"],
];

fn aeon(words: &[&str], on: bool, state: &Path) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_aeon"));
    command.args(words).env("AEON_HISTORY_DIR", state);
    // No settings of the account that runs the test, and none of the logs that
    // its tools left.
    let homes = [
        "USERPROFILE",
        "HOME",
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
        "GEMINI_CLI_HOME",
    ];
    command.envs(homes.map(|home| (home, state)));
    // An empty folder of logs: no process is looked at, let alone touched.
    std::fs::create_dir_all(state.join("logs")).unwrap();
    command.arg("--root").arg(state.join("logs"));
    match on {
        true => command.env("AEON_UNTESTED_ACTIONS", "1"),
        false => command.env_remove("AEON_UNTESTED_ACTIONS"),
    };
    command.output().unwrap()
}

#[test]
fn the_commands_say_so_and_a_trial_turns_them_on() {
    let state = aeon::scratch::test_dir("actions-off");
    for words in ACTS {
        let off = aeon(words, false, &state);
        let said = String::from_utf8_lossy(&off.stderr);
        assert_eq!(off.status.code(), Some(2), "{words:?} {said}");
        let expected = "Aeon: Actions are off until they have been tested";
        assert_eq!(said.trim(), expected, "{words:?}");
        assert!(off.stdout.is_empty());
        let on = aeon(words, true, &state);
        let said = String::from_utf8_lossy(&on.stderr);
        assert_eq!(on.status.code(), Some(1), "{words:?} {said}");
        assert!(said.contains("no run or task none is running"), "{said}");
    }
}
