// SPDX-License-Identifier: BSD-3-Clause
//! Why a run ended as it did, from its exit code and the end of its output.
//!
//! A cause is `ok`, `setup`, `permission`, `limit`, `provider`, `timeout`,
//! `stopped`, `no change`, `failed` or `unknown`, with the line it was read
//! from. An exit code of 0 alone is not `ok`: some CLIs exit 0 after a tool
//! was refused, or with nothing done.

/// Causes that say nothing about the model: such a run is not counted.
pub const NOT_THE_MODEL: [&str; 4] = ["setup", "permission", "limit", "provider"];

/// Runs in a row with such a cause that are reported as a setup problem.
pub const IN_A_ROW: usize = 3;

pub fn is_not_the_model(cause: &str) -> bool {
    cause == "interrupted" || NOT_THE_MODEL.contains(&cause)
}

/// Whose fault a cause is: `setup`, `provider`, `model`, `nobody` or
/// `unknown`.
pub fn fault(cause: &str) -> &'static str {
    match cause {
        "setup" | "permission" => "setup",
        "limit" | "provider" => "provider",
        "no change" | "failed" => "model",
        "ok" | "stopped" | "interrupted" => "nobody",
        _ => "unknown",
    }
}

/// What to do about a cause.
pub fn next(cause: &str) -> &'static str {
    match cause {
        "ok" => "Nothing: the run did what was asked. Review its change.",
        "setup" => {
            "Correct the command or the sign-in that the line names, then start the run again."
        }
        "permission" => {
            "Allow the tool the CLI asked for in its settings, then start the run again."
        }
        "limit" => {
            "Wait for the reset of the limit or use another agent, then start the run again."
        }
        "provider" => "Start the run again later: the service failed, not the model.",
        "timeout" => "Look at the last output: give the run more time, or make the task smaller.",
        "interrupted" => {
            "The connection was lost after a pause. Retry if the work is still needed."
        }
        "stopped" => "Start the run again if its work is still wanted.",
        "no change" => "Read the last output: the brief may be unclear, or nothing was left to do.",
        "failed" => {
            "Read the last output and stderr.log, then correct the brief or use another model."
        }
        _ => "Read stdout.log and stderr.log in the run's log folder.",
    }
}

/// What is known of a run when it ended.
#[derive(Clone, Copy, Debug, Default)]
pub struct Facts<'a> {
    pub exit: Option<i64>,
    /// Why the command did not start.
    pub spawn_error: Option<&'a str>,
    pub stopped: bool,
    pub timed_out: bool,
    /// Why the watchdog stopped it.
    pub stalled: Option<&'a str>,
    /// Bytes on both outputs; None when that was not kept.
    pub output_bytes: Option<u64>,
    /// The end of each output.
    pub stdout: &'a str,
    pub stderr: &'a str,
    /// None when that is not known.
    pub files_changed: Option<u64>,
    pub change_asked: bool,
}

/// The cause and the line of text it was read from.
pub fn of(f: &Facts) -> (&'static str, String) {
    let own = |cause, line: &str| (cause, line.to_owned());
    if let Some(why) = f.spawn_error {
        return own("setup", why);
    }
    if f.stopped {
        return own("stopped", "stopped on request");
    }
    let read = [f.stderr, f.stdout].into_iter().find_map(refused);
    if let Some(line) = read {
        return own("permission", line);
    }
    if let Some(why) = f.stalled {
        return own("timeout", why);
    }
    if f.timed_out {
        return own("timeout", "the time limit was reached");
    }
    let silent = f.output_bytes == Some(0);
    let idle = f.files_changed == Some(0) && f.change_asked;
    if f.exit != Some(0) || silent || idle {
        // What the CLI says of itself is on stderr; a model writes on stdout.
        // After real work, or what may be, only the last words tell why it
        // ended.
        let idle = f.files_changed == Some(0);
        let last = |t: &'_ str| if idle { 0 } else { ending(t) };
        let said = [(f.stderr, true), (f.stdout, false)];
        let mut said = said.into_iter().map(|(t, cli)| named(&t[last(t)..], cli));
        if let Some((cause, line)) = said.find_map(|found| found) {
            return own(cause, line);
        }
    }
    match f.exit {
        None => own("unknown", "no exit code"),
        Some(5) if f.files_changed.unwrap_or(0) == 0 => own("no change", "exit code 5"),
        Some(0) if idle && silent => own("no change", "printed nothing and changed nothing"),
        Some(0) if idle => own("no change", "changed no file"),
        Some(0) if silent => own("unknown", "printed nothing"),
        Some(0) => own("ok", "exit code 0"),
        Some(code) => {
            let last = [f.stderr, f.stdout]
                .into_iter()
                .find_map(|t| t.lines().map(str::trim).rfind(|l| !l.is_empty()));
            match last {
                Some(line) => own("failed", line),
                None => ("failed", format!("exit code {code}")),
            }
        }
    }
}

/// The line that says a tool was refused because nobody could be asked.
/// Only the words of a CLI count: both what was needed and that it was not
/// given. A model that writes about permissions says neither.
pub fn refused(text: &str) -> Option<&str> {
    text.lines().map(str::trim).rfind(|line| {
        // A quoted or numbered line is a file the agent showed.
        let quoted = line.starts_with(['"', '\'', '`', '+', '-', '|', '#', '/', '>'])
            || line.starts_with(|c: char| c.is_ascii_digit());
        let l = line.to_lowercase();
        !quoted
            && l.contains("permission")
            && (l.contains("auto-denied")
                || l.contains("cannot prompt")
                || l.contains("requires approval") && l.contains("non-interactive"))
    })
}

/// Where the last three lines with words in them start.
fn ending(text: &str) -> usize {
    let mut at = 0;
    let starts: Vec<usize> = text
        .split_inclusive('\n')
        .filter_map(|line| {
            let start = at;
            at += line.len();
            (!line.trim().is_empty()).then_some(start)
        })
        .collect();
    starts.len().checked_sub(3).map_or(0, |i| starts[i])
}

/// The first line that names the setup, a limit or the provider as the reason.
/// On the output a model writes to (not `cli`), it must read as a message.
fn named(text: &str, cli: bool) -> Option<(&'static str, &str)> {
    text.lines().map(str::trim).find_map(|line| {
        let l = line.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| l.contains(w));
        // The CLI's own words on how it was called.
        const CALLED: &[&str] = &[
            "invalid model selection",
            "conflicts with --",
            "unexpected argument",
            "unrecognized argument",
            "unrecognized option",
            "unknown option",
            "unknown flag",
            "flag provided but not defined",
            "unknown model",
            "not logged in",
            "please log in",
            "please run /login",
            "login required",
            "invalid api key",
            "is not recognized as an internal or external command",
        ];
        let message = cli || error_line(&l) || CALLED.iter().any(|w| l.starts_with(w));
        if message && has(CALLED) {
            return Some(("setup", line));
        }
        if !error_line(&l) {
            return None;
        }
        if has(&[
            "unauthorized",
            "authenticationerror",
            "model not found",
            "model_not_found",
        ]) || status(&l, &["401", "403"])
        {
            return Some(("setup", line));
        }
        if has(&[
            "rate limit",
            "rate_limit",
            "ratelimit",
            "too many requests",
            "usage limit",
            "weekly limit",
            "quota",
            "resource_exhausted",
            "insufficient credits",
            "payment required",
        ]) || status(&l, &["402", "429"])
        {
            return Some(("limit", line));
        }
        crate::bench::provider_error_text(line).then_some(("provider", line))
    })
}

/// Whether a line (in lower case) reports an error rather than tells of one.
fn error_line(l: &str) -> bool {
    [
        "error:",
        "error code",
        "status code",
        "\"error\"",
        "exception",
        "litellm",
        "http ",
        "you've hit",
        "you have hit",
        "exceeded",
    ]
    .iter()
    .any(|m| l.contains(m))
        || l.starts_with("error")
}

fn status(l: &str, codes: &[&str]) -> bool {
    [
        "error code: ",
        "status code: ",
        "status code ",
        "status: ",
        "http ",
        "\"code\": ",
        "\"code\":",
    ]
    .iter()
    .any(|w| codes.iter().any(|c| l.contains(&format!("{w}{c}"))))
}

#[cfg(test)]
mod tests {
    use super::*;

    const REFUSED: &str = "jetski: no output produced \u{2014} a tool required the \"command\" permission that headless mode cannot prompt for, so it was auto-denied. Add an allow-rule.";
    const MODEL: &str = "error: invalid model selection (--model \"m\" --effort \"high\"): --model m conflicts with --effort=high";

    fn facts() -> Facts<'static> {
        Facts {
            exit: Some(0),
            output_bytes: Some(10),
            stdout: "done\n",
            files_changed: Some(1),
            change_asked: true,
            ..Default::default()
        }
    }

    #[test]
    fn every_cause_has_its_rule() {
        let base = facts();
        for (f, cause, line) in [
            (base, "ok", "exit code 0"),
            (
                Facts {
                    spawn_error: Some("not found"),
                    ..base
                },
                "setup",
                "not found",
            ),
            (
                Facts {
                    exit: Some(1),
                    stderr: MODEL,
                    ..base
                },
                "setup",
                MODEL,
            ),
            (
                Facts {
                    stderr: REFUSED,
                    stdout: "",
                    files_changed: Some(0),
                    ..base
                },
                "permission",
                REFUSED,
            ),
            (
                Facts {
                    exit: Some(1),
                    stderr: "Error: usage limit reached",
                    ..base
                },
                "limit",
                "Error: usage limit reached",
            ),
            (
                Facts {
                    exit: Some(1),
                    stderr: "error code: 503",
                    ..base
                },
                "provider",
                "error code: 503",
            ),
            (
                Facts {
                    exit: Some(1),
                    stderr: "error code: 429",
                    ..base
                },
                "limit",
                "error code: 429",
            ),
            (
                Facts {
                    exit: Some(1),
                    stderr: "error code: 401",
                    ..base
                },
                "setup",
                "error code: 401",
            ),
            (
                Facts {
                    timed_out: true,
                    ..base
                },
                "timeout",
                "the time limit was reached",
            ),
            (
                Facts {
                    stalled: Some("quiet"),
                    exit: Some(-1),
                    ..base
                },
                "timeout",
                "quiet",
            ),
            (
                Facts {
                    stopped: true,
                    stderr: MODEL,
                    ..base
                },
                "stopped",
                "stopped on request",
            ),
            (
                Facts {
                    files_changed: Some(0),
                    ..base
                },
                "no change",
                "changed no file",
            ),
            (
                Facts {
                    files_changed: Some(0),
                    stdout: "",
                    output_bytes: Some(0),
                    ..base
                },
                "no change",
                "printed nothing and changed nothing",
            ),
            (
                Facts {
                    exit: Some(5),
                    files_changed: None,
                    ..base
                },
                "no change",
                "exit code 5",
            ),
            (
                Facts {
                    exit: Some(2),
                    stderr: "a\nboom\n\n",
                    ..base
                },
                "failed",
                "boom",
            ),
            (
                Facts {
                    exit: Some(2),
                    stdout: "",
                    ..base
                },
                "failed",
                "exit code 2",
            ),
            (Facts { exit: None, ..base }, "unknown", "no exit code"),
            (
                Facts {
                    stdout: "",
                    output_bytes: Some(0),
                    ..base
                },
                "unknown",
                "printed nothing",
            ),
            // A review is asked for words, not for a change.
            (
                Facts {
                    files_changed: Some(0),
                    change_asked: false,
                    ..base
                },
                "ok",
                "exit code 0",
            ),
            (
                Facts {
                    files_changed: None,
                    ..base
                },
                "ok",
                "exit code 0",
            ),
        ] {
            assert_eq!(of(&f), (cause, line.to_owned()), "{f:?}");
        }
    }

    #[test]
    fn a_refused_tool_is_no_success_though_files_changed() {
        let f = Facts {
            stderr: REFUSED,
            ..facts()
        };
        assert_eq!(of(&f).0, "permission");
    }

    #[test]
    fn the_words_of_a_model_or_a_shown_file_are_no_cause() {
        for text in [
            "I handled the quota and the rate limit in client.rs.",
            "The permission check now denies the request.",
            "+ jetski: a tool required the permission, so it was auto-denied",
            "12: permission auto-denied",
        ] {
            let f = Facts {
                stdout: text,
                files_changed: Some(0),
                ..facts()
            };
            assert_eq!(of(&f).0, "no change", "{text}");
        }
        // A model that only talks of such a message did not get it.
        let talk = "I looked at how an unknown option is handled; users must please log in.";
        let f = Facts {
            stdout: talk,
            files_changed: Some(0),
            ..facts()
        };
        assert_eq!(of(&f).0, "no change");
        let f = Facts {
            stdout: "Not logged in. Please run /login",
            ..f
        };
        assert_eq!(of(&f).0, "setup");
        // Without a count of the changed files work may have been done.
        let f = Facts {
            stderr: "a: unknown option\nb\nc\nd",
            exit: Some(1),
            files_changed: None,
            ..facts()
        };
        assert_eq!(of(&f), ("failed", "d".into()));
        // After real work an error the agent met on its way says nothing.
        let f = Facts {
            stdout: "error code: 429\ndone",
            ..facts()
        };
        assert_eq!(of(&f).0, "ok");
        let early = "tool: unknown option\na\nb\nc\n";
        let f = Facts {
            stderr: early,
            exit: Some(1),
            ..facts()
        };
        assert_eq!(of(&f), ("failed", "c".into()));
        let f = Facts {
            files_changed: Some(0),
            ..f
        };
        assert_eq!(of(&f).0, "setup");
    }

    #[test]
    fn each_cause_has_a_fault_and_a_next_step() {
        assert!(is_not_the_model("interrupted"));
        assert_eq!(fault("interrupted"), "nobody");
        for cause in NOT_THE_MODEL {
            assert!(matches!(fault(cause), "setup" | "provider") && is_not_the_model(cause));
        }
        for cause in ["ok", "timeout", "stopped", "no change", "failed", "unknown"] {
            assert!(!is_not_the_model(cause), "{cause}");
            assert!(!next(cause).is_empty());
        }
    }
}
