// SPDX-License-Identifier: BSD-3-Clause
//! Starting a tool for one turn: in its folder, without a window, with the
//! text on its standard input and its output read line by line. The tool is
//! held together with all it starts, so that a stop ends them and nothing
//! else. Tests put a made-up starter in the place of this one.
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A line of a tool's output is at most this long; what is longer says
/// nothing.
const LINE_MAX: u64 = 4 << 20;
/// How much of what a tool says beside its output is kept, to say why it
/// ended.
const SAID_MAX: usize = 4096;
/// How long a tool that closed its output has to end by itself.
const LEAVES: Duration = Duration::from_secs(5);

/// One turn to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub program: &'static str,
    pub args: Vec<String>,
    /// The folder the tool runs in.
    pub folder: PathBuf,
    /// What goes to its standard input, and nowhere else.
    pub input: String,
}

/// How a tool ended: its exit code, None when it was ended, and the end of
/// what it said beside its output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ended {
    pub code: Option<i32>,
    pub said: String,
}

/// Ends a tool and all it started.
pub type Stop = Arc<dyn Fn() + Send + Sync>;

/// A tool that answers.
pub trait Running: Send {
    /// The next line it prints; None at the end of its output.
    fn line(&mut self) -> io::Result<Option<String>>;
    fn stopper(&self) -> Stop;
    /// Wait for its end.
    fn end(self: Box<Self>) -> Ended;
}

/// What a chat needs of the system.
pub trait Starter: Send + Sync {
    /// Whether the program is installed.
    fn has(&self, program: &str) -> bool;
    fn start(&self, call: Call) -> io::Result<Box<dyn Running>>;
}

/// The programs of this computer.
pub(super) struct System;

/// Where `program` is, as a shell would find it on PATH. On Windows npm
/// installs a tool as a command script, which starting by name does not find.
fn found(program: &str, dirs: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    let ends: &[&str] = match cfg!(windows) {
        true => &[".exe", ".cmd", ".bat"],
        false => &[""],
    };
    let mut files = dirs.filter(|dir| dir.is_absolute()).flat_map(|dir| {
        ends.iter()
            .map(move |end| dir.join(format!("{program}{end}")))
    });
    files.find(|file| file.is_file())
}

fn on_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    found(program, std::env::split_paths(&path))
}

impl Starter for System {
    fn has(&self, program: &str) -> bool {
        on_path(program).is_some()
    }

    fn start(&self, call: Call) -> io::Result<Box<dyn Running>> {
        crate::rights::may_start()?;
        let program = on_path(call.program).ok_or(io::ErrorKind::NotFound)?;
        let mut command = Command::new(program);
        crate::quiet::no_window(&mut command)
            .args(&call.args)
            .current_dir(&call.folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in crate::run::child_env() {
            match value {
                Some(value) => command.env(key, value),
                None => command.env_remove(key),
            };
        }
        let (mut child, tree) = crate::run::held::spawn(&mut command)?;
        // Beside the reading: the answer may begin before the text is read.
        if let Some(mut stdin) = child.stdin.take() {
            let input = call.input.into_bytes();
            std::thread::spawn(move || stdin.write_all(&input));
        }
        let said = Arc::new(Mutex::new(Vec::new()));
        let beside = child.stderr.take().map(|stderr| {
            let said = said.clone();
            std::thread::spawn(move || keep_end(stderr, &said))
        });
        let output = child.stdout.take().map(BufReader::new);
        Ok(Box::new(Tool {
            child,
            output,
            said,
            beside,
            tree: Arc::new(Mutex::new(tree)),
        }))
    }
}

/// Read `from` to its end and keep the last [`SAID_MAX`] bytes of it.
fn keep_end(mut from: impl Read, said: &Mutex<Vec<u8>>) {
    let mut part = [0; 1024];
    while let Ok(n @ 1..) = from.read(&mut part) {
        let mut said = said.lock().unwrap_or_else(|e| e.into_inner());
        said.extend_from_slice(&part[..n]);
        let over = said.len().saturating_sub(SAID_MAX);
        said.drain(..over);
    }
}

/// The next line of `from`, without its end; an empty one for a line that is
/// too long. None at the end.
pub(super) fn next_line(from: &mut impl BufRead) -> io::Result<Option<String>> {
    let mut line = Vec::new();
    if from.take(LINE_MAX + 1).read_until(b'\n', &mut line)? == 0 {
        return Ok(None);
    }
    if !line.ends_with(b"\n") && line.len() as u64 > LINE_MAX {
        from.skip_until(b'\n')?;
        line.clear();
    }
    let text = String::from_utf8_lossy(&line);
    Ok(Some(text.trim_end_matches(['\n', '\r']).to_owned()))
}

struct Tool {
    child: Child,
    output: Option<BufReader<ChildStdout>>,
    said: Arc<Mutex<Vec<u8>>>,
    /// Reads what it says beside its output.
    beside: Option<std::thread::JoinHandle<()>>,
    tree: Arc<Mutex<crate::run::held::Tree>>,
}

impl Running for Tool {
    fn line(&mut self) -> io::Result<Option<String>> {
        match &mut self.output {
            Some(output) => next_line(output),
            None => Ok(None),
        }
    }

    fn stopper(&self) -> Stop {
        let tree = self.tree.clone();
        Arc::new(move || {
            let _ = tree.lock().unwrap_or_else(|e| e.into_inner()).kill();
        })
    }

    fn end(mut self: Box<Self>) -> Ended {
        // One that closed its output and stays is ended with what it started.
        let until = Instant::now() + LEAVES;
        let mut status = None;
        while status.is_none() && Instant::now() < until {
            status = self.child.try_wait().ok().flatten();
            if status.is_none() {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        (self.stopper())();
        let status = status.or_else(|| self.child.wait().ok());
        // Nobody has the other end now.
        if let Some(beside) = self.beside.take() {
            let _ = beside.join();
        }
        let said = self.said.lock().unwrap_or_else(|e| e.into_inner());
        Ended {
            code: status.and_then(|s| s.code()),
            said: String::from_utf8_lossy(&said).into_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_is_found_where_a_shell_finds_it() {
        let root = crate::scratch::test_dir("chat-found");
        let dirs = ["a", "b"].map(|d| root.join(d));
        for dir in &dirs {
            std::fs::create_dir_all(dir).unwrap();
        }
        let name = |end: &str| format!("tool{end}");
        let (program, script) = match cfg!(windows) {
            true => (name(".exe"), name(".cmd")),
            false => (name(""), name("")),
        };
        std::fs::write(dirs[1].join(&script), "").unwrap();
        let find = || found("tool", dirs.clone().into_iter());
        assert_eq!(find(), Some(dirs[1].join(&script)));
        std::fs::write(dirs[0].join(&program), "").unwrap();
        assert_eq!(find(), Some(dirs[0].join(&program)));
        assert_eq!(found("other", dirs.clone().into_iter()), None);
        // A folder that is no full path may be anybody's. (Where a program
        // has an ending, no file of this name is there anyway.)
        let here = [PathBuf::from("src/chat/samples")].into_iter();
        assert_eq!(found("claude-ready.jsonl", here), None);
    }

    #[test]
    fn a_line_has_an_end_and_a_longest() {
        let mut text = io::Cursor::new(b"one\r\ntwo\n\nlast".to_vec());
        let mut lines = Vec::new();
        while let Some(line) = next_line(&mut text).unwrap() {
            lines.push(line);
        }
        assert_eq!(lines, ["one", "two", "", "last"]);
        let long = vec![b'x'; LINE_MAX as usize + 2];
        let mut text = io::Cursor::new([&long[..], b"\nnext\n"].concat());
        assert_eq!(next_line(&mut text).unwrap().as_deref(), Some(""));
        assert_eq!(next_line(&mut text).unwrap().as_deref(), Some("next"));
        assert_eq!(next_line(&mut text).unwrap(), None);
    }

    #[test]
    fn only_the_end_of_what_a_tool_says_beside_is_kept() {
        let said = Mutex::new(Vec::new());
        let text = [vec![b'a'; SAID_MAX], b"the end".to_vec()].concat();
        keep_end(&text[..], &said);
        let said = said.into_inner().unwrap();
        assert_eq!(said.len(), SAID_MAX);
        assert!(said.ends_with(b"athe end"));
    }

    #[test]
    fn with_the_rights_no_tool_is_started() {
        let _rights = crate::rights::testing::pretend(true, false);
        let call = Call {
            program: "aeon-test-no-such-program",
            args: Vec::new(),
            folder: PathBuf::from("."),
            input: String::new(),
        };
        let why = System.start(call).err().unwrap();
        assert_eq!(why.to_string(), crate::rights::NOT_STARTED);
    }
}
