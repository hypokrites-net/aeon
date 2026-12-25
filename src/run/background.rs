// SPDX-License-Identifier: BSD-3-Clause
//! `aeon run --background`: the run in a process without a window. That
//! process is an `aeon run` as any other, so nothing but its own end ends the
//! run. The command that starts it hands over its folder, its arguments, its
//! input and its environment as every program hands them to what it starts:
//! nothing of them is written anywhere. It waits only for the word that the
//! run has begun.
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Write};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

/// The word after `run` by which the started process knows that it has no
/// window.
pub const WORD: &str = "--internal-background";
/// What it says once the run has begun, before the run's ID.
const READY: &str = "aeon-run-ready ";
/// How long it has for that: the program of a provider may be asked for its
/// usage first, and a large folder is looked through.
const LIMIT: Duration = Duration::from_secs(120);
/// The most of its messages from before that word.
const SAYS: u64 = 1 << 16;

const RIGHTS: &str = "with administrator rights Aeon starts no run in the background";
/// Said when the system does not let the run leave the job of the caller.
pub const HELD: &str = "the program around this command holds what is started in it: the run may end when that program does";
const GONE: &str = "the command that started this run is gone, so the run was ended";

static INSIDE: AtomicBool = AtomicBool::new(false);
static SAID: AtomicBool = AtomicBool::new(false);

/// This process carries its run without a window.
pub fn enter() {
    INSIDE.store(true, Ordering::Release);
}

pub fn inside() -> bool {
    INSIDE.load(Ordering::Acquire)
}

/// The run has begun, or waits for the end of a pause: tell who started this
/// process, once, and print nothing from here on. Nobody there to hear it: an
/// error, and the run ends, as its ID would be known to nobody.
pub(super) fn ready(run: &str) -> io::Result<()> {
    if !inside() || SAID.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    say(&mut io::stdout().lock(), run)?;
    crate::resident::hush()
}

fn say(to: &mut impl Write, run: &str) -> io::Result<()> {
    writeln!(to, "{READY}{run}")
        .and_then(|()| to.flush())
        .map_err(|_| io::Error::other(GONE))
}

/// What to start in the background.
#[derive(Debug)]
pub struct Order {
    pub run: String,
    /// The words after `aeon run`, as they were given.
    pub args: Vec<OsString>,
    /// What was read from the standard input already.
    pub input: Option<String>,
}

/// The command line of the process that carries the run.
fn words(order: &Order) -> Vec<OsString> {
    let mut words: Vec<OsString> = vec!["run".into(), WORD.into()];
    // Before the caller's own words: an ID among those counts.
    words.extend(["--run-id".into(), order.run.clone().into()]);
    words.extend(order.args.iter().cloned());
    words
}

/// Start the run and wait until it has begun. What to say beside its ID.
pub fn start(order: &Order) -> io::Result<Option<String>> {
    // Not even with the word that allows other commands to start a program.
    if crate::rights::held() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, RIGHTS));
    }
    let mut command = crate::quiet::command(std::env::current_exe()?);
    command
        .args(words(order))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if order.input.is_some() {
        command.stdin(Stdio::piped());
    } else if !io::stdin().is_terminal() {
        // A prompt that is piped to the command.
        command.stdin(Stdio::inherit());
    }
    // Or whoever reads what this command prints would wait for the run's end.
    crate::resident::keep_ends();
    let (mut child, free) = crate::resident::begin(&mut command)?;
    if let (Some(mut stdin), Some(input)) = (child.stdin.take(), order.input.clone()) {
        std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    }
    let said = begun(&mut child, LIMIT)?;
    let held = (!free).then(|| HELD.to_owned());
    let lines: Vec<_> = said.into_iter().chain(held).collect();
    Ok((!lines.is_empty()).then(|| lines.join("\n")))
}

fn begun(child: &mut Child, limit: Duration) -> io::Result<Option<String>> {
    let missing = || io::Error::other("no pipe to the run");
    let out = child.stdout.take().ok_or_else(missing)?;
    let err = said(child.stderr.take().ok_or_else(missing)?);
    let heard = heard(out, limit);
    if heard != Heard::Ready {
        let _ = child.kill();
        let _ = child.wait();
    }
    // It ends with the word that the run has begun, or with the process.
    let err = err.recv_timeout(Duration::from_secs(2)).ok();
    match heard {
        Heard::Ready => Ok(err),
        Heard::Ended => {
            let why = err.unwrap_or_else(|| "the run ended before it began".into());
            Err(io::Error::other(why))
        }
        Heard::Late => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!(
                "the run had not begun after {} seconds and was ended",
                limit.as_secs()
            ),
        )),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Heard {
    Ready,
    Ended,
    Late,
}

/// Wait for the word that the run has begun.
fn heard(from: impl Read + Send + 'static, limit: Duration) -> Heard {
    let (tell, told) = channel();
    std::thread::spawn(move || {
        let mut lines = BufReader::new(from).lines().map_while(Result::ok);
        let _ = tell.send(lines.any(|line| line.starts_with(READY)));
    });
    match told.recv_timeout(limit) {
        Ok(true) => Heard::Ready,
        Ok(false) | Err(RecvTimeoutError::Disconnected) => Heard::Ended,
        Err(RecvTimeoutError::Timeout) => Heard::Late,
    }
}

/// Its messages up to their end, without the name that is put before them
/// again. Nothing is sent where there are none.
fn said(from: impl Read + Send + 'static) -> Receiver<String> {
    let (tell, told) = channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = from.take(SAYS).read_to_end(&mut bytes);
        let text = String::from_utf8_lossy(&bytes);
        let own = |line: &str| {
            let line = line.trim_end();
            let named = line.get(..6).filter(|n| n.eq_ignore_ascii_case("aeon: "));
            line[named.map_or(0, str::len)..].to_owned()
        };
        let lines: Vec<_> = text.lines().map(own).filter(|l| !l.is_empty()).collect();
        if !lines.is_empty() {
            let _ = tell.send(lines.join("\n"));
        }
    });
    told
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(args: &[&str]) -> Order {
        Order {
            run: "r-1".into(),
            args: args.iter().map(OsString::from).collect(),
            input: None,
        }
    }

    #[test]
    fn what_carries_the_run_is_an_aeon_run_with_its_id_before_the_callers_words() {
        let given = ["--background", "--a2a", "t.json", "--", "tool", "--run-id"];
        let words = words(&order(&given));
        assert_eq!(words[..4], ["run", WORD, "--run-id", "r-1"]);
        assert_eq!(words[4..], given);
    }

    #[test]
    fn with_the_rights_no_run_starts_in_the_background() {
        for allowed in [false, true] {
            let _rights = crate::rights::testing::pretend(true, allowed);
            let why = start(&order(&[])).unwrap_err();
            assert_eq!(why.kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(why.to_string(), RIGHTS);
        }
    }

    #[test]
    fn the_word_that_a_run_has_begun_is_heard_and_nothing_else_is_taken_for_it() {
        let limit = Duration::from_secs(30);
        let mut word = b"a line of git\n".to_vec();
        say(&mut word, "r-1").unwrap();
        assert_eq!(heard(io::Cursor::new(word), limit), Heard::Ready);
        assert_eq!(heard(&b"a line\n"[..], limit), Heard::Ended);
        // It is there and says nothing.
        let (silent, held) = io::pipe().unwrap();
        assert_eq!(heard(silent, Duration::from_millis(20)), Heard::Late);
        drop(held);
    }

    #[test]
    fn a_run_whose_starter_is_gone_does_not_begin() {
        struct Gone;
        impl Write for Gone {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        assert_eq!(say(&mut Gone, "r").unwrap_err().to_string(), GONE);
    }

    #[test]
    fn its_messages_are_passed_on_without_the_name() {
        let text = &b"Aeon: one\naeon: two\n\nthree\n"[..];
        assert_eq!(said(text).recv().unwrap(), "one\ntwo\nthree");
        assert!(said(&b"\n"[..]).recv().is_err());
    }
}
