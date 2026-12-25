// SPDX-License-Identifier: BSD-3-Clause
//! The built program with a scratch state folder: a run without a window
//! begins, outlives the resident that shows it, is followed and is stopped.
use aeon::resident::connect;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// Only a test that fails waits this long.
const LIMIT: Duration = Duration::from_secs(60);
/// What a resident that is told to end has.
const END: Duration = Duration::from_secs(5);
const NAME: &str = "AEON_TEST_HANDED_OVER";
const SECRET: &str = "made-up-key-7f3a9c51";

/// The built program with `root` for all that it would read of the account.
fn aeon(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_aeon"));
    command
        .args(args)
        .env("AEON_HISTORY_DIR", root)
        .env("AEON_HOME", root)
        .envs(["USERPROFILE", "HOME"].map(|home| (home, root)))
        .envs(["CODEX_HOME", "CLAUDE_CONFIG_DIR", "GEMINI_CLI_HOME"].map(|home| (home, root)))
        .env("AEON_PROCESS_SNAPSHOT", "[]")
        .env_remove("AEON_RUN_ID")
        .env_remove("AEON_FEEDBACK_AGENT")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// What a command prints on its two outputs; it succeeds.
fn says(mut command: Command) -> (String, String) {
    let out = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    let [text, beside] = [out.stdout, out.stderr].map(|b| String::from_utf8_lossy(&b).into_owned());
    assert!(out.status.success(), "{}: {text}\n{beside}", out.status);
    (text, beside)
}

/// A process that also a test that fails leaves not running.
struct Running(Child);

impl Running {
    fn ends_within(&mut self, limit: Duration) -> ExitStatus {
        let end = Instant::now() + limit;
        loop {
            match self.0.try_wait().unwrap() {
                Some(status) => return status,
                None => assert!(Instant::now() < end, "still there after {limit:?}"),
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Stops the run, however the test ends.
struct Stopped<'a>(&'a Path);

impl Drop for Stopped<'_> {
    fn drop(&mut self) {
        let _ = aeon(self.0, &["stop", "bg-1"]).status();
    }
}

fn until(what: &str, mut is: impl FnMut() -> bool) {
    let end = Instant::now() + LIMIT;
    while !is() {
        assert!(Instant::now() < end, "not within {LIMIT:?}: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `aeon serve`, once it listens; what it says goes to `said`.
fn serve(root: &Path, said: &Path) -> Running {
    let mut command = aeon(root, &["serve"]);
    let file = fs::File::create(said).unwrap();
    let child = Running(command.stderr(file).spawn().unwrap());
    until("aeon serve listens", || connect(root).is_ok());
    child
}

fn files(dir: &Path, all: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        match entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            true => files(&entry.path(), all),
            false => all.push(entry.path()),
        }
    }
}

#[test]
fn a_run_without_a_window_outlives_the_resident_and_is_followed_and_stopped() {
    let dir = aeon::scratch::test_dir("background");
    let root: &Path = &dir;
    let (work, logs) = (root.join("work"), root.join("logs"));
    fs::create_dir(&work).unwrap();
    let mut first = serve(root, &root.join("first.txt"));

    // Its command returns with the ID alone, though its output is a pipe that
    // the run could have kept open.
    let run = |id: &str, more: &[&str], command: &[&str]| {
        let mut run = aeon(root, &["run", "--background", "--task", "T1::Sample"]);
        run.args(["--agent", "Builder", "--run-id", id, "--log"])
            .arg(logs.join(id))
            .args(more)
            .arg("--")
            .args(command)
            .env(NAME, SECRET)
            .current_dir(&work);
        run
    };
    let worker = [env!("CARGO_BIN_EXE_fixture"), "hear", NAME];
    let (id, _) = says(run("bg-1", &[], &worker));
    let _stopped = Stopped(root);
    assert_eq!(id.trim_end(), "bg-1");

    // From then on it is found: who follows it gets what it prints, and it is
    // held and let go on.
    let mut follow = aeon(root, &["log", "--follow", "bg-1"]);
    follow.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut follow = Running(follow.spawn().unwrap());
    let (out, err) = (follow.0.stdout.take(), follow.0.stderr.take());
    says(aeon(root, &["pause", "bg-1"]));
    says(aeon(root, &["resume", "bg-1"]));

    // One that can't begin is an error of the command, with the reason.
    for (id, more, command, why) in [
        (
            "bg-2",
            &[][..],
            &["aeon-test-no-such-program"][..],
            "cannot start",
        ),
        ("bg-3", &["--prompt", "missing.md"], &worker, ""),
    ] {
        let mut failed = run(id, more, command);
        let out = failed.stderr(Stdio::piped()).output().unwrap();
        let beside = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success() && out.stdout.is_empty(), "{id}");
        assert!(
            beside.starts_with("Aeon: ") && beside.contains(why),
            "{beside}"
        );
    }

    // The folder and the environment of the caller are the run's.
    let mut log = Vec::new();
    until("the worker speaks", || {
        log.clear();
        files(&logs.join("bg-1"), &mut log);
        log.retain(|path| path.ends_with("stdout.log"));
        let text = log.first().map(|path| fs::read_to_string(path).unwrap());
        text.is_some_and(|text| text.lines().count() == 2)
    });
    let text = fs::read_to_string(&log[0]).unwrap();
    assert!(
        text.contains(&format!("heard {} letters", SECRET.len())),
        "{text}"
    );
    assert!(text.trim_end().ends_with("work"), "{text}");

    // The resident ends alone, and says that the run goes on.
    let (quit, _) = says(aeon(root, &["top", "--quit"]));
    assert_eq!(
        quit.trim_end(),
        "Aeon in the background has ended; 1 run goes on"
    );
    assert!(first.ends_within(END).success());
    let said = fs::read_to_string(root.join("first.txt")).unwrap();
    assert!(said.contains("Aeon: serving ") && said.contains("Aeon: ended"));
    let mut runs = aeon(root, &["runs", "--json", "--root"]);
    runs.arg(&logs);
    let (runs, _) = says(runs);
    assert!(runs.contains("bg-1"), "{runs}");

    // The system's signal to end, where a test can send one.
    #[cfg(unix)]
    {
        let mut second = serve(root, &root.join("second.txt"));
        let told = Command::new("kill")
            .args(["-TERM", &second.0.id().to_string()])
            .status();
        assert!(told.unwrap().success());
        assert!(second.ends_within(END).success());
        assert!(connect(root).is_err());
    }

    // It is stopped, and who follows it is told of its end.
    says(aeon(root, &["stop", "bg-1"]));
    assert!(follow.ends_within(LIMIT).success());
    let out = std::io::read_to_string(out.unwrap()).unwrap();
    let err = std::io::read_to_string(err.unwrap()).unwrap();
    assert_eq!(out, text);
    assert!(err.contains("the run has ended"), "{err}");

    // Nothing of the environment stands anywhere.
    let mut all = Vec::new();
    files(root, &mut all);
    assert!(all.len() > 5, "{all:?}");
    for path in all {
        let bytes = fs::read(&path).unwrap_or_default();
        let holds = |what: &str| bytes.windows(what.len()).any(|w| w == what.as_bytes());
        assert!(!holds(SECRET), "{}", path.display());
    }
}
