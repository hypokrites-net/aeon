// SPDX-License-Identifier: BSD-3-Clause
//! Collect evidence for the confirming agent around the supervised coder run.
use super::{RunOutcome, RunRequest, status_code};
use crate::secrets;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Debug, PartialEq, Eq)]
pub struct Acceptance {
    pub exit_code: i32,
    /// Combined stdout and stderr, including a notice if truncated.
    pub output: Vec<u8>,
}

pub(super) trait CommandRunner {
    fn run(&self, command: &str, cwd: &Path) -> io::Result<Acceptance>;
}

pub(super) struct Bash;

impl CommandRunner for Bash {
    fn run(&self, command: &str, cwd: &Path) -> io::Result<Acceptance> {
        let (reader, writer) = io::pipe()?;
        let mut child = bash(command)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(writer.try_clone()?)
            .stderr(writer)
            .spawn()?;
        let output = capture(reader);
        let status = child.wait()?;
        Ok(Acceptance {
            exit_code: status_code(&status),
            output: output?,
        })
    }
}

fn bash(command: &str) -> Command {
    let mut bash = Command::new("bash");
    crate::settings::hand(&mut bash);
    bash.args(["-c", command]);
    bash
}

const MAX_OUTPUT: usize = 1024 * 1024;

fn capture(mut reader: impl Read) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    reader
        .by_ref()
        .take(MAX_OUTPUT as u64)
        .read_to_end(&mut output)?;
    // Keep draining the pipe so a verbose check can finish.
    if io::copy(&mut reader, &mut io::sink())? > 0 {
        output.extend_from_slice(b"\n[acceptance output truncated]\n");
    }
    Ok(output)
}

fn snapshot(source: &Path, destination: &Path) -> io::Result<()> {
    let mut input = File::open(source)?;
    if destination.exists() && source.canonicalize()? == destination.canonicalize()? {
        return Ok(());
    }
    // Fix rounds reuse the folder of the run, and the old copy may have links.
    crate::files::replace_with(destination, |output| {
        secrets::copy(&mut input, output).map(|_| ())
    })
}

pub(super) fn run(
    req: &RunRequest,
    cwd: &Path,
    runner: &dyn CommandRunner,
    coder: impl FnOnce() -> io::Result<RunOutcome>,
) -> io::Result<RunOutcome> {
    let logs = &req.log_dir;
    fs::create_dir_all(logs)?;
    if let Some(prompt) = &req.prompt {
        snapshot(&cwd.join(prompt), &logs.join("prompt.md"))?;
    }
    let mut outcome = coder()?;
    // A run that sleeps has not ended: it is checked when it has.
    if outcome.asleep {
        return Ok(outcome);
    }
    let report = cwd.join("REPORT.md");
    match report.symlink_metadata() {
        Ok(meta) if meta.is_file() => snapshot(&report, &logs.join("REPORT.md"))?,
        Ok(_) => (),
        Err(err) if err.kind() == io::ErrorKind::NotFound => (),
        Err(err) => return Err(err),
    }
    if let Some(command) = &req.accept {
        let mut result = runner.run(command, cwd).unwrap_or_else(|err| Acceptance {
            exit_code: 127,
            output: format!("cannot run acceptance: {err}\n").into_bytes(),
        });
        result.output = secrets::blank_bytes(&result.output);
        crate::files::replace_with(&logs.join("acceptance.log"), |log| {
            writeln!(log, "exit_code={}", result.exit_code)?;
            log.write_all(&result.output)
        })?;
        outcome.acceptance = Some(result);
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::{supervise::request_path, watchdog::Limits};
    use std::cell::Cell;

    #[test]
    fn the_check_records_where_the_run_does() {
        let dir = crate::scratch::test_dir("acceptance-ledger");
        let _trial = crate::settings::tests::trial(&dir, "[ledger]\nfolder = ~\n");
        let bash = bash("true");
        let mut given = bash.get_envs();
        let ledger = given.find(|(name, _)| *name == crate::settings::LEDGER);
        assert_eq!(ledger.unwrap().1, Some(dir.as_os_str()));
    }

    struct Stub<'a> {
        request: &'a RunRequest,
        cwd: &'a Path,
        called: Cell<bool>,
        code: i32,
        output: &'a [u8],
    }

    impl CommandRunner for Stub<'_> {
        fn run(&self, command: &str, cwd: &Path) -> io::Result<Acceptance> {
            assert!(!self.called.replace(true));
            assert_eq!(Some(command), self.request.accept.as_deref());
            assert_eq!(cwd, self.cwd);
            assert_eq!(fs::read(cwd.join("prompt.txt"))?, b"coder finished");
            fs::write(cwd.join("REPORT.md"), "check changed report")?;
            Ok(Acceptance {
                exit_code: self.code,
                output: self.output.to_vec(),
            })
        }
    }

    fn check(
        command: Option<&str>,
        code: i32,
        output: &[u8],
        report: Option<&str>,
        coder_code: i32,
    ) {
        let cwd = crate::scratch::test_dir(&format!("accept-{code}"));
        check_round(&cwd, command, code, output, report, coder_code);
        fs::remove_dir_all(cwd).unwrap();
    }

    fn check_round(
        cwd: &Path,
        command: Option<&str>,
        code: i32,
        output: &[u8],
        report: Option<&str>,
        coder_code: i32,
    ) {
        let logs = cwd.join("run");
        let brief = format!("brief {code}");
        fs::write(cwd.join("prompt.txt"), &brief).unwrap();
        let req = RunRequest {
            agent: "coder".into(),
            task: "task".into(),
            run_id: "id".into(),
            log_dir: logs.clone(),
            prompt: Some("prompt.txt".into()),
            accept: command.map(String::from),
            limits: Limits::lookup("code", "small").unwrap(),
            timeout: None,
            program: "coder".into(),
            args: vec![],
            error_patterns: vec![],
            stdin: crate::run::Input::Null,
            stop_on_tui: false,
        };
        let stub = Stub {
            request: &req,
            cwd,
            called: Cell::new(false),
            code,
            output,
        };
        let outcome = run(&req, cwd, &stub, || {
            fs::write(cwd.join("prompt.txt"), "coder finished")?;
            if let Some(text) = report {
                fs::write(cwd.join("REPORT.md"), text)?;
            }
            Ok(RunOutcome {
                spawn_failed: false,
                first_output_ms: None,
                stalled: false,
                exit_code: coder_code,
                stopped: false,
                timed_out: false,
                acceptance: None,
                tui: false,
                browser: false,
                asleep: false,
            })
        })
        .unwrap();
        assert_eq!(outcome.exit_code, coder_code);
        assert_eq!(fs::read_to_string(logs.join("prompt.md")).unwrap(), brief);
        let saved = logs.join("REPORT.md");
        if let Some(text) = report {
            assert_eq!(fs::read_to_string(saved).unwrap(), text);
        } else {
            assert!(!saved.exists());
        }
        assert_eq!(stub.called.get(), command.is_some());
        let log = logs.join("acceptance.log");
        if command.is_some() {
            let result = outcome.acceptance.unwrap();
            assert_eq!(result.exit_code, code);
            assert_eq!(result.output, output);
            assert_eq!(
                fs::read(log).unwrap(),
                [format!("exit_code={code}\n").as_bytes(), output].concat()
            );
        } else {
            assert!(outcome.acceptance.is_none());
            assert!(!log.exists());
        }
    }

    #[test]
    fn evidence_holds_no_secret() {
        let cwd = crate::scratch::test_dir("accept-secret");
        fs::write(cwd.join("a"), "SECRET=made-up\n").unwrap();
        snapshot(&cwd.join("a"), &cwd.join("b")).unwrap();
        assert_eq!(fs::read(cwd.join("b")).unwrap(), b"SECRET=[redacted]\n");

        struct Tells;
        impl CommandRunner for Tells {
            fn run(&self, _: &str, _: &Path) -> io::Result<Acceptance> {
                let output = b"API_KEY=made-up\n\xff".to_vec();
                Ok(Acceptance {
                    exit_code: 0,
                    output,
                })
            }
        }
        let req = RunRequest {
            agent: "coder".into(),
            task: "task".into(),
            run_id: "id".into(),
            log_dir: cwd.join("run"),
            prompt: None,
            accept: Some("check".into()),
            limits: Limits::lookup("code", "small").unwrap(),
            timeout: None,
            program: "coder".into(),
            args: vec![],
            error_patterns: vec![],
            stdin: crate::run::Input::Null,
            stop_on_tui: false,
        };
        let ended = RunOutcome {
            spawn_failed: false,
            first_output_ms: None,
            stalled: false,
            exit_code: 0,
            stopped: false,
            timed_out: false,
            acceptance: None,
            tui: false,
            browser: false,
            asleep: false,
        };
        let outcome = run(&req, &cwd, &Tells, || Ok(ended)).unwrap();
        let want = b"API_KEY=[redacted]\n\xff";
        assert_eq!(outcome.acceptance.unwrap().output, want);
        let log = fs::read(cwd.join("run/acceptance.log")).unwrap();
        assert_eq!(log, [&b"exit_code=0\n"[..], want].concat());
    }

    #[test]
    fn second_round_replaces_evidence_in_same_run_dir() {
        let cwd = crate::scratch::test_dir("rounds");
        check_round(&cwd, Some("verify"), 1, b"failed", Some("first report"), 0);
        let logs = cwd.join("run");
        let previous = logs.join("REPORT.md.round1");
        fs::hard_link(logs.join("REPORT.md"), &previous).unwrap();
        let stop = request_path(&logs, 42);
        fs::write(&stop, 123u32.to_le_bytes()).unwrap();

        check_round(&cwd, Some("verify"), 0, b"ok", Some("fixed"), 0);
        assert_eq!(fs::read(previous).unwrap(), b"first report");
        assert_eq!(fs::read(stop).unwrap(), 123u32.to_le_bytes());
        fs::remove_dir_all(cwd).unwrap();
    }

    #[test]
    fn passing_check_preserves_coder_failure() {
        check(Some("verify a"), 0, b"ok\n", Some("first report"), 9);
    }

    #[test]
    fn failing_check_preserves_coder_success() {
        check(
            Some("test b && test c"),
            17,
            b"failed\n\xff",
            Some("second report"),
            0,
        );
    }

    #[test]
    fn missing_report_still_checks() {
        check(Some("lint"), 3, b"warning", None, 2);
    }

    #[test]
    fn no_command_still_saves_files() {
        check(None, 42, b"", Some("no checks"), 0);
    }

    #[test]
    fn capture_marks_only_overflow() {
        let bytes = vec![7; MAX_OUTPUT + 1];
        assert_eq!(capture(&bytes[..MAX_OUTPUT]).unwrap(), &bytes[..MAX_OUTPUT]);
        let result = capture(&bytes[..]).unwrap();
        assert_eq!(&result[..MAX_OUTPUT], &bytes[..MAX_OUTPUT]);
        assert_eq!(&result[MAX_OUTPUT..], b"\n[acceptance output truncated]\n");
    }
}
