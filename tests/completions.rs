// SPDX-License-Identifier: BSD-3-Clause

#[path = "../src/completions.rs"]
mod completions;

use std::ffi::OsString;

fn candidates<'a>(script: &'a str, marker: &str) -> Vec<&'a str> {
    script
        .split_once(marker)
        .unwrap_or_else(|| panic!("missing {marker}"))
        .1
        .split_once("compadd -- ")
        .unwrap()
        .1
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .collect()
}

#[test]
fn public_commands_and_actions() {
    let script = completions::zsh();
    assert!(script.starts_with("#compdef aeon\n\n_aeon() {"));
    assert!(script.contains("\n  compdef _aeon aeon\n"));
    let top = candidates(&script, "CURRENT == 2");
    for command in [
        "-h", "--help", "top", "run", "runs", "watch", "stop", "freeze", "resume", "halt", "slow",
        "priority", "mcp", "sessions", "export", "history", "profile", "tune", "dispatch",
    ] {
        assert!(top.contains(&command), "{command}");
    }
    for (command, actions) in [
        ("deep", "status start stop"),
        ("bench", "run report schedule"),
        (
            "ledger",
            "build survival audit nightly cost report archive --json",
        ),
        ("report", "list agent ledger hourly weekly"),
        ("market", "refresh basket show"),
        ("queue", "tag list"),
        ("prompt", "compile ab set select tune-step"),
        ("completions", "zsh"),
    ] {
        assert!(top.contains(&command), "{command}");
        let actual = candidates(&script, &format!("    {command})\n"));
        for action in actions.split_whitespace() {
            assert!(actual.contains(&action), "{command} {action}");
        }
    }
    for hidden in ["--internal-etw-helper", "frobnicate", "--bogus"] {
        assert!(!script.contains(hidden));
    }
}

#[test]
fn flags_are_scoped_to_the_documented_action() {
    let script = completions::zsh();
    // Check the help synopsis independently of the parser table.
    let help = completions::USAGE;
    for line in help.lines().filter_map(|l| l.strip_prefix("aeon ")) {
        let mut words = line.split_whitespace();
        let names = words.next().unwrap().trim_matches(['[', ']']);
        let second = words.next().unwrap_or("");
        let actions = match second {
            "NAME" => "ledger|hourly|weekly",
            s if s.starts_with(|c: char| c.is_ascii_lowercase()) => s,
            _ => "*",
        };
        for name in names.split('|') {
            assert!(
                candidates(&script, "CURRENT == 2").contains(&name),
                "{line}"
            );
            for action in actions.split('|') {
                if action != "*" {
                    assert!(
                        candidates(&script, &format!("    {name})\n")).contains(&action),
                        "{line}"
                    );
                }
                let flags = line
                    .split_once(' ')
                    .map_or("", |(_, args)| args)
                    .split([' ', '[', ']', '|'])
                    .filter(|w| w.starts_with("--"));
                for flag in flags {
                    let marker = if name == "ledger" && action == "*" {
                        "    ledger)\n".to_owned()
                    } else {
                        format!("    {name}\\ {action})\n")
                    };
                    assert!(
                        candidates(&script, &marker).contains(&flag),
                        "{line}: {flag}"
                    );
                }
            }
        }
    }
    assert!(!candidates(&script, "    stop\\ *)").contains(&"--policy"));
    assert!(!candidates(&script, "    bench\\ report)").contains(&"--roster"));
}

/// The book's guide shows commands that the command line takes.
#[test]
fn the_guide_of_the_book_is_accepted() {
    let guide = include_str!("../bench/book/README.md");
    let lines: Vec<_> = guide.lines().filter(|l| l.starts_with("aeon ")).collect();
    assert!(lines.iter().any(|l| l.contains("bench book add")));
    assert!(
        lines
            .iter()
            .any(|l| l.contains("bench run") && l.contains("--book"))
    );
    for line in lines {
        let mut words = line.split_whitespace().skip(1).map(OsString::from);
        let name = words.next().unwrap();
        let args: Vec<_> = words.collect();
        let said = completions::read(name.to_str().unwrap(), &args);
        assert!(said.is_ok(), "{line}: {said:?}");
    }
}

#[test]
fn parser_checks_options_but_leaves_values_and_child_arguments_alone() {
    let valid = |name, args: &str| {
        completions::read(
            name,
            &args
                .split_whitespace()
                .map(OsString::from)
                .collect::<Vec<_>>(),
        )
        .is_ok()
    };
    assert!(!valid("frobnicate", ""));
    assert!(!valid("market", "frobnicate"));
    assert!(!valid("prompt", "select --bogus"));
    assert!(valid("run", "--error-pattern --bogus -- tool --bogus"));
    assert!(valid("bench", "run -- tool --bogus"));
}

#[test]
fn bench_run_accepts_the_tune_flags_on_the_command_line() {
    let args: Vec<OsString> = [
        "run",
        "--agent",
        "Ember-OR",
        "--price",
        "0.07,0.35",
        "--pace",
        "15",
        "--model-settings",
        "x.yml",
        "--max-usd",
        "1.5",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    assert!(completions::read("bench", &args).is_ok());
}

#[test]
fn dispatch_is_completed_and_validated() {
    let script = completions::zsh();
    let flags = candidates(&script, "    dispatch\\ *)\n");
    for flag in ["--agent", "--task", "--brief", "--base", "--dry-run"] {
        assert!(flags.contains(&flag), "{flag}");
    }
    let ok: Vec<OsString> = ["--agent", "codex", "--dry-run"].map(OsString::from).into();
    assert!(completions::read("dispatch", &ok).is_ok());
    let bad: Vec<OsString> = ["--schedule"].map(OsString::from).into();
    assert!(completions::read("dispatch", &bad).is_err());
}
