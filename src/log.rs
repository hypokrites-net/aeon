// SPDX-License-Identifier: BSD-3-Clause
//! What a long command tells its user on stderr while it works, by level.
//! `aeon bench run` and `aeon tune` use it; another command takes it up with
//! [`take`] and [`start`]. stdout keeps the command's result and nothing else.
//!
//! One line each, written at once:
//! `TIME LEVEL AGENT·MODEL·EFFORT TASK n/N KIND: REASON [LOG FOLDER]`.
//! A reason is Aeon's own words or an error's first line, never a prompt, an
//! answer, a test, a key, an environment value or what a provider sent back.
use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Each level prints its own lines and those of the levels before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Off,
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

pub const LEVELS: [(&str, Level); 6] = [
    ("off", Level::Off),
    ("error", Level::Error),
    ("warn", Level::Warn),
    ("info", Level::Info),
    ("debug", Level::Debug),
    ("trace", Level::Trace),
];

/// The level used when `--log` is absent.
pub const VARIABLE: &str = "AEON_LOG";

impl Level {
    /// The level of that name, in lower or upper case.
    pub fn parse(s: &str) -> Option<Level> {
        LEVELS
            .iter()
            .find(|(n, _)| s == *n || s == n.to_uppercase())
            .map(|(_, l)| *l)
    }

    pub fn name(self) -> &'static str {
        LEVELS[self as usize].0
    }
}

/// Takes `--log LEVEL` out of the flags before `--`. Without it the level is
/// `variable` (the value of AEON_LOG), and `error` when that is unset or empty.
pub fn take(
    mut args: Vec<OsString>,
    variable: Option<&OsStr>,
) -> Result<(Vec<OsString>, Level), String> {
    let names = LEVELS.map(|(n, _)| n).join("|");
    let end = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let level = |from: &str, v: &OsStr| {
        v.to_str()
            .and_then(Level::parse)
            .ok_or_else(|| format!("{from} must be one of {names}"))
    };
    let Some(at) = args[..end].iter().position(|a| a == "--log") else {
        let level = match variable.filter(|v| !v.is_empty()) {
            Some(v) => level(VARIABLE, v)?,
            None => Level::Error,
        };
        return Ok((args, level));
    };
    let value = args[..end]
        .get(at + 1)
        .ok_or_else(|| format!("--log needs a level: {names}"))?;
    let level = level("--log", value)?;
    args.drain(at..at + 2);
    if args[..end - 2].iter().any(|a| a == "--log") {
        return Err("--log is given twice".into());
    }
    Ok((args, level))
}

struct Log {
    level: Level,
    out: Box<dyn Write>,
    now: fn() -> chrono::DateTime<chrono::Utc>,
    who: String,
    /// The log folder of the whole pass, then the attempt and its folder.
    pass: Option<PathBuf>,
    attempt: Option<(String, PathBuf)>,
}

thread_local! {
    // A pass runs on one thread, and tests capture their own lines.
    static LOG: RefCell<Option<Log>> = const { RefCell::new(None) };
}

/// From here on this thread's lines up to `level` go to stderr.
pub fn start(level: Level) {
    set(level, Box::new(io::stderr()), crate::clock::now);
}

fn set(level: Level, out: Box<dyn Write>, now: fn() -> chrono::DateTime<chrono::Utc>) {
    let log = Log {
        level,
        out,
        now,
        who: "-".into(),
        pass: None,
        attempt: None,
    };
    LOG.with(|l| *l.borrow_mut() = Some(log));
}

fn change(f: impl FnOnce(&mut Log)) {
    LOG.with(|l| {
        if let Some(log) = l.borrow_mut().as_mut() {
            f(log)
        }
    });
}

/// The agent, model and effort the next lines are about.
pub fn pass(agent: &str, model: &str, effort: Option<&str>) {
    change(|l| {
        let known = [Some(agent), Some(model), effort];
        let known: Vec<&str> = known.into_iter().flatten().collect();
        l.who = plain(&known.join("\u{b7}"));
        l.pass = None;
        l.attempt = None;
    });
}

/// The next lines are about the whole pass, logged in `dir`.
pub fn pass_folder(dir: &Path) {
    change(|l| {
        l.pass = Some(dir.into());
        l.attempt = None;
    });
}

/// The next lines are about the pass again, no longer about an attempt.
pub fn pass_again() {
    change(|l| l.attempt = None);
}

/// The next lines are about attempt `n` of `of` at `task`, logged in `dir`.
pub fn attempt(task: &str, n: usize, of: usize, dir: &Path) {
    change(|l| l.attempt = Some((format!("{} {n}/{of}", plain(task)), dir.into())));
}

/// One line at `level`; `reason` is only built when the line is printed.
/// A stderr that cannot be written never stops the work.
pub fn say(level: Level, kind: &str, reason: impl FnOnce() -> String) {
    change(|l| {
        if level > l.level || level == Level::Off {
            return;
        }
        let (attempt, dir) = match &l.attempt {
            Some((a, d)) => (a.as_str(), Some(d)),
            None => ("- -", l.pass.as_ref()),
        };
        let dir = dir.map_or("-".into(), |d| d.to_string_lossy());
        let line = format!(
            "{} {} {} {attempt} {kind}: {} [{}]\n",
            (l.now)().format("%Y-%m-%dT%H:%M:%SZ"),
            level.name(),
            l.who,
            safe(&reason()),
            dir.replace(char::is_control, " "),
        );
        let _ = l
            .out
            .write_all(line.as_bytes())
            .and_then(|()| l.out.flush());
    });
}

/// Longest name or reason printed.
const LONGEST: usize = 160;

fn plain(s: &str) -> String {
    let s = s.replace(char::is_control, " ");
    match s.char_indices().nth(LONGEST) {
        Some((at, _)) => format!("{}...", &s[..at]),
        None => s,
    }
}

/// The first line of `text` without anything that looks like a key.
fn safe(text: &str) -> String {
    const NAMES: [&str; 6] = [
        "key",
        "token",
        "secret",
        "password",
        "authorization",
        "bearer",
    ];
    let named = |w: &str| {
        let w = w.to_lowercase();
        NAMES.iter().any(|n| w.ends_with(n))
    };
    // A long run of letters and digits together: a key, a hash, an id.
    let key = |w: &str| {
        w.split(|c: char| !c.is_ascii_alphanumeric() && !"_-+=".contains(c))
            .any(|p| {
                p.starts_with("sk-")
                    || p.len() >= 20
                        && p.contains(|c: char| c.is_ascii_digit())
                        && p.contains(|c: char| c.is_ascii_alphabetic())
            })
    };
    let mut hide = false;
    let words: Vec<String> = text
        .lines()
        .next()
        .unwrap_or_default()
        .split(' ')
        .map(|w| {
            let assigned = w
                .find(['=', ':'])
                .filter(|at| named(w[..*at].trim_matches(|c: char| !c.is_ascii_alphanumeric())));
            let was = std::mem::take(&mut hide);
            match assigned {
                Some(at) if at + 1 < w.len() => format!("{}[redacted]", &w[..=at]),
                // `Authorization: Bearer KEY`: the value is a later word.
                Some(_) => {
                    hide = true;
                    w.into()
                }
                None if w.eq_ignore_ascii_case("bearer") => {
                    hide = true;
                    w.into()
                }
                None if was || key(w) => "[redacted]".into(),
                None => w.into(),
            }
        })
        .collect();
    // Then by the one list of what a secret is.
    plain(&crate::secrets::blank(&words.join(" ")))
}

/// Runs `f` and returns what it printed at `level`, all at one fixed time.
#[cfg(test)]
pub(crate) fn captured<T>(level: Level, f: impl FnOnce() -> T) -> (T, String) {
    #[derive(Clone, Default)]
    struct Kept(std::rc::Rc<RefCell<Vec<u8>>>);
    impl Write for Kept {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().extend(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let kept = Kept::default();
    set(level, Box::new(kept.clone()), || {
        chrono::DateTime::from_timestamp(1_797_854_400, 0).unwrap()
    });
    let out = f();
    LOG.with(|l| *l.borrow_mut() = None);
    let text = String::from_utf8(kept.0.take()).unwrap();
    (out, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<OsString> {
        s.split(' ').map(OsString::from).collect()
    }

    #[test]
    fn the_flag_wins_over_the_variable_and_error_is_the_default() {
        let level = |a: &str, v: Option<&str>| take(args(a), v.map(OsStr::new)).map(|t| t.1);
        assert_eq!(level("run", None), Ok(Level::Error));
        assert_eq!(level("run", Some("")), Ok(Level::Error));
        assert_eq!(level("run", Some("debug")), Ok(Level::Debug));
        assert_eq!(level("run --log warn", Some("debug")), Ok(Level::Warn));
        // The flag decides alone: a wrong variable does not matter then.
        assert_eq!(level("run --log off", Some("loud")), Ok(Level::Off));
        for (name, l) in LEVELS {
            assert_eq!(l.name(), name);
            assert_eq!(level(&format!("run --log {name}"), None), Ok(l));
            let upper = name.to_uppercase();
            assert_eq!(level(&format!("run --log {upper}"), None), Ok(l));
            assert_eq!(level("run", Some(&upper)), Ok(l));
        }
        let (rest, _) = take(args("run --agent A --log info --trials 3"), None).unwrap();
        assert_eq!(rest, args("run --agent A --trials 3"));
        // After `--` it belongs to the command.
        let own = args("run --agent A -- x --log dir");
        assert_eq!(take(own.clone(), None), Ok((own, Level::Error)));
    }

    #[test]
    fn a_missing_or_wrong_level_names_the_levels() {
        let err = |a: &str, v: Option<&str>| take(args(a), v.map(OsStr::new)).unwrap_err();
        let all = "off|error|warn|info|debug|trace";
        assert_eq!(
            err("run --log", None),
            format!("--log needs a level: {all}")
        );
        assert_eq!(
            err("run --log -- x", None),
            format!("--log needs a level: {all}")
        );
        assert_eq!(
            err("run --log loud", None),
            format!("--log must be one of {all}")
        );
        assert_eq!(
            err("run --log Info", None),
            format!("--log must be one of {all}")
        );
        assert_eq!(
            err("run", Some("loud")),
            format!("AEON_LOG must be one of {all}")
        );
        assert_eq!(
            err("run --log info --log warn", None),
            "--log is given twice"
        );
    }

    #[test]
    fn keys_never_reach_a_line_and_reasons_stay_short() {
        for (text, shown) in [
            ("grader timed out after 30 s", "grader timed out after 30 s"),
            (
                "OPENAI_API_KEY=abc123 is wrong",
                "OPENAI_API_KEY=[redacted] is wrong",
            ),
            (
                "Authorization: Bearer abc123 refused",
                "Authorization: Bearer [redacted] refused",
            ),
            ("password: hunter2 refused", "password: [redacted] refused"),
            ("bad (sk-or-v1-9f8e)", "bad [redacted]"),
            ("bad 0123456789abcdef0123", "bad [redacted]"),
            // What only the list of all secrets knows.
            ("at https://me:pw@host", "at https://[redacted]@host"),
            ("first\nsecond", "first"),
            ("a\tb\u{1b}[2Jc", "a b [2Jc"),
        ] {
            assert_eq!(safe(text), shown);
        }
        assert_eq!(safe(&"ab ".repeat(100)).chars().count(), LONGEST + 3);
    }

    #[test]
    fn a_stderr_that_fails_does_not_stop_the_work() {
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }
        set(Level::Trace, Box::new(Closed), crate::clock::now);
        say(Level::Error, "cli", || "exit code 1".into());
        LOG.with(|l| *l.borrow_mut() = None);
        // Without a log nothing is printed either.
        say(Level::Error, "cli", || unreachable!());
    }
}
