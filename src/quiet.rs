// SPDX-License-Identifier: BSD-3-Clause
//! Short commands of other programs: no window, no input, and an end.
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

/// Have `command` open no window on Windows.
pub(crate) fn no_window(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    command
}

/// A command without a window that gets no input and prints nothing.
pub(crate) fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    no_window(&mut command)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// What `command` prints when it is given `input`, and how it ended. What
/// takes longer than `limit` is killed, and more than `most` bytes are an
/// error. Its standard error is read when the caller made a pipe for it.
pub(crate) fn output(
    command: &mut Command,
    input: Vec<u8>,
    limit: Duration,
    most: u64,
) -> io::Result<Output> {
    // With the rights of the system no other program is started.
    crate::rights::may_start()?;
    let end = Instant::now() + limit;
    if !input.is_empty() {
        command.stdin(Stdio::piped());
    }
    let mut child = command.stdout(Stdio::piped()).spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        // On a thread of its own, as the answer may begin before its end.
        std::thread::spawn(move || stdin.write_all(&input));
    }
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let (out, err) = (out.map(|o| all_of(o, most)), err.map(|e| all_of(e, most)));
    let read = || -> io::Result<Output> {
        // Both end with the command, or with what it left running.
        let stdout = got(out, end)?;
        let stderr = got(err, end)?;
        let status = ended(|| child.try_wait(), end)?;
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    };
    let done = read();
    if done.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    done
}

/// How something ended that `ask` tells of, when it does before `end`. A
/// program may close its output and go on.
fn ended<T>(mut ask: impl FnMut() -> io::Result<Option<T>>, end: Instant) -> io::Result<T> {
    loop {
        if let Some(status) = ask()? {
            return Ok(status);
        }
        if Instant::now() >= end {
            return Err(io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Read a pipe to its end beside the caller, who may stop waiting.
fn all_of(pipe: impl Read + Send + 'static, most: u64) -> Receiver<io::Result<Vec<u8>>> {
    let (send, answer) = channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = pipe.take(most.saturating_add(1)).read_to_end(&mut bytes);
        let _ = send.send(match read {
            Ok(_) if bytes.len() as u64 > most => Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "it printed too much",
            )),
            read => read.map(|_| bytes),
        });
    });
    answer
}

fn got(pipe: Option<Receiver<io::Result<Vec<u8>>>>, end: Instant) -> io::Result<Vec<u8>> {
    let Some(pipe) = pipe else {
        return Ok(Vec::new());
    };
    let left = end.saturating_duration_since(Instant::now());
    pipe.recv_timeout(left)
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_the_rights_nothing_is_started() {
        // A program that is nowhere: only who asks first can tell.
        let nowhere = || command("aeon-test-no-such-program");
        let ask = |mut c: Command| output(&mut c, vec![], Duration::from_secs(5), 64);
        let _rights = crate::rights::testing::pretend(true, false);
        let why = ask(nowhere()).unwrap_err();
        assert_eq!(why.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(why.to_string(), crate::rights::NOT_STARTED);
        // The command line of this command said so: the system is asked.
        let _flagged = crate::rights::testing::pretend(true, true);
        assert_eq!(ask(nowhere()).unwrap_err().kind(), io::ErrorKind::NotFound);
        let _normal = crate::rights::testing::pretend(false, false);
        assert_eq!(ask(nowhere()).unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn what_is_read_has_a_most_and_an_end() {
        let read = |bytes: &'static [u8], most| all_of(bytes, most).recv().unwrap();
        assert_eq!(read(b"four", 4).unwrap(), b"four");
        let long = read(b"fives", 4).unwrap_err();
        assert_eq!(long.kind(), io::ErrorKind::FileTooLarge);
        // Whoever still has the other end says nothing more.
        let (pipe, held) = io::pipe().unwrap();
        let waits = all_of(pipe, 4);
        let end = Instant::now() + Duration::from_millis(20);
        let late = got(Some(waits), end).unwrap_err();
        assert_eq!(late.kind(), io::ErrorKind::TimedOut);
        assert!(end.elapsed() < Duration::from_secs(30));
        drop(held);
        // Nor is one waited for that closed its output and goes on.
        let late = ended(|| Ok(None::<()>), end).unwrap_err();
        assert_eq!(late.kind(), io::ErrorKind::TimedOut);
        assert_eq!(ended(|| Ok(Some(3)), end).unwrap(), 3);
    }
}
