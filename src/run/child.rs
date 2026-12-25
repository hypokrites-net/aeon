// SPDX-License-Identifier: BSD-3-Clause
//! What a run starts: the request, and the command made of it with its
//! environment, which opens no browser and gives no terminal.
use super::{log, record, watchdog};
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

/// What `aeon run` was asked to launch.
#[derive(Debug)]
pub struct RunRequest {
    pub agent: String,
    pub task: String,
    pub run_id: String,
    pub log_dir: PathBuf,
    pub prompt: Option<PathBuf>,
    pub accept: Option<String>,
    pub limits: watchdog::Limits,
    pub timeout: Option<Duration>,
    pub program: OsString,
    pub args: Vec<OsString>,
    /// Added to [`log::DEFAULT_ERROR_PATTERNS`]. An empty list keeps the defaults.
    pub error_patterns: Vec<String>,
    /// Where the child's stdin comes from.
    pub stdin: Input,
    /// End the run as soon as the child opens a full-screen terminal UI
    /// (headless callers: bench and tune), instead of waiting for the timeout.
    pub stop_on_tui: bool,
}

/// The child's stdin. Never the owner's terminal: an agent CLI that sees a TTY
/// may open its TUI or wait on a prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// A bench prompt too long to pass on the command line.
    PromptFile,
    /// The null device (bench, tune).
    Null,
    /// aeon's own stdin when it is a pipe or file (a dispatch script piping
    /// the prompt, e.g. `codex exec -`); the null device when it is a terminal.
    Piped,
}

impl Input {
    /// Whether the child gets aeon's own stdin, given whether that is a terminal.
    pub fn inherits(self, parent_is_terminal: bool) -> bool {
        self == Input::Piped && !parent_is_terminal
    }
}

/// Byte sequences that switch a terminal to the alternate screen: a full-screen TUI.
const TUI_SEQUENCES: [&[u8]; 3] = [b"\x1b[?1049h", b"\x1b[?1047h", b"\x1b[?47h"];

/// Whether a process command line is a browser or URL opener (the
/// tripwire of headless runs).
pub fn browser_process(command: &str) -> bool {
    let c = command.to_lowercase().replace('\\', "/");
    let first = match c.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or(""),
        None => c.split_whitespace().next().unwrap_or(""),
    };
    let exe = first
        .rsplit('/')
        .next()
        .unwrap_or("")
        .trim_end_matches(".exe")
        .to_owned();
    matches!(
        exe.as_str(),
        "chrome"
            | "msedge"
            | "firefox"
            | "brave"
            | "opera"
            | "iexplore"
            | "explorer"
            | "xdg-open"
            | "open"
            | "wslview"
            | "sensible-browser"
            | "x-www-browser"
            | "gnome-open"
            | "kde-open"
    ) || match exe.as_str() {
        "rundll32" => c.contains("url.dll"),
        "cmd" => shell_runs(&c, first, "start", &["/c", "/k"]),
        "powershell" | "pwsh" => shell_runs(&c, first, "start-process", &["-c", "-command"]),
        _ => false,
    }
}

/// Whether the shell `exe` is told to run `name` in this command line: as the
/// first word, after one of `options` or after a separator. Elsewhere the
/// word is an argument, as in `npm start`.
fn shell_runs(line: &str, exe: &str, name: &str, options: &[&str]) -> bool {
    let rest = line.trim_start_matches('"');
    let rest = rest.strip_prefix(exe).unwrap_or(rest);
    let rest = rest.trim_start_matches('"');
    rest.split(['&', '|', '(', ';', '{', '\n']).any(|part| {
        let mut words = part.split_whitespace();
        let mut before = "";
        words.any(|word| {
            let first = before.is_empty() || options.contains(&before);
            before = word;
            first && word.trim_matches(['"', '\'', '@']) == name
        })
    })
}

/// Whether `bytes` holds a TUI start sequence.
pub fn opens_tui(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    while let Some(at) = crate::secrets::position(0x1b, rest) {
        rest = &rest[at..];
        if TUI_SEQUENCES.iter().any(|seq| rest.starts_with(seq)) {
            return true;
        }
        rest = &rest[1..];
    }
    false
}

/// The environment every agent child gets so nothing opens the owner's browser:
/// `BROWSER`/`GH_BROWSER` name one no-op program (Python 3.12 takes the whole
/// value as the program name), and on Unix the display variables are removed so
/// xdg-open/wslview fall back to `$BROWSER`. Set (Some) or removed (None).
/// Windows `start`/ShellExecute and macOS `open` have no environment switch;
/// headless flags and stdin from the null device are the guard there.
pub fn child_env() -> Vec<(&'static str, Option<&'static OsStr>)> {
    let noop = if cfg!(windows) {
        noop_browser().as_os_str()
    } else {
        "true".as_ref()
    };
    let mut env = vec![
        ("BROWSER", Some(noop)),
        ("GH_BROWSER", Some(noop)),
        // Python CLIs (aider) print UTF-8 glyphs; a cp1252 console crashes them.
        ("PYTHONUTF8", Some("1".as_ref())),
        ("PYTHONIOENCODING", Some("utf-8".as_ref())),
    ];
    if cfg!(unix) {
        env.extend([("DISPLAY", None), ("WAYLAND_DISPLAY", None)]);
    }
    env
}

/// The no-op program [`child_env`] names as the browser, as a path to check.
/// On Windows it is the one of Git: of the `git` on PATH, else where Git is
/// installed as a rule.
pub fn noop_browser() -> &'static Path {
    static FOUND: OnceLock<PathBuf> = OnceLock::new();
    FOUND.get_or_init(|| {
        if !cfg!(windows) {
            return "/usr/bin/true".into();
        }
        let path = std::env::var_os("PATH").unwrap_or_default();
        git_true(std::env::split_paths(&path))
            .unwrap_or_else(|| r"C:\Program Files\Git\usr\bin\true.exe".into())
    })
}

/// The `true.exe` of the Git whose `git.exe` is in one of these folders: it
/// has that in `cmd`, `bin` or `mingw64\bin`.
fn git_true(mut dirs: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    dirs.find_map(|dir| {
        if !dir.is_absolute() || !dir.join("git.exe").is_file() {
            return None;
        }
        let homes = dir.ancestors().skip(1).take(2);
        let mut found = homes.map(|home| home.join("usr").join("bin").join("true.exe"));
        found.find(|path| path.is_file())
    })
}

/// Refuse a headless launch when the no-op browser is missing: without it
/// Python's `webbrowser` falls through to the system's default browser.
pub fn check_noop_browser(noop: &Path) -> io::Result<()> {
    if noop.is_file() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "the no-op browser {} is missing{}; a child could open your browser, so nothing is launched",
                noop.display(),
                if cfg!(windows) {
                    " (install Git for Windows)"
                } else {
                    ""
                }
            ),
        ))
    }
}

/// The command script a bare name means on Windows, as a shell there finds
/// it: npm installs `codex` as `codex.cmd`, and starting a program by its
/// name looks for an .exe only. None when there is an .exe, or no script.
fn script(program: &OsStr, dirs: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    let name = program.to_str()?;
    if name.is_empty() || name.contains(['/', '\\', ':']) {
        return None;
    }
    let mut found = None;
    for dir in dirs {
        if dir.join(format!("{name}.exe")).is_file() {
            return None;
        }
        found = found.or_else(|| {
            let scripts = ["cmd", "bat"].map(|end| dir.join(format!("{name}.{end}")));
            scripts.into_iter().find(|p| p.is_file())
        });
    }
    found
}

/// The child command, before host containment: piped output, stdin per
/// [`Input`], and [`child_env`]. Returns the command and whether stdin is inherited.
pub fn child_command(req: &RunRequest, cwd: &Path, parent_is_terminal: bool) -> (Command, bool) {
    let script = if cfg!(windows) {
        let path = std::env::var_os("PATH").unwrap_or_default();
        script(&req.program, std::env::split_paths(&path))
    } else {
        None
    };
    let mut cmd = match script {
        Some(path) => Command::new(path),
        None => Command::new(&req.program),
    };
    let inherit = req.stdin.inherits(parent_is_terminal);
    cmd.args(&req.args)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if inherit {
            Stdio::inherit()
        } else {
            Stdio::null()
        });
    for (key, value) in child_env() {
        match value {
            Some(v) => cmd.env(key, v),
            None => cmd.env_remove(key),
        };
    }
    crate::settings::hand(&mut cmd);
    // The task, where the OS shows it: the child's environment block.
    cmd.env("AEON_TASK", &req.task);
    cmd.env("AEON_FEEDBACK_AGENT", &req.agent);
    // Never the model of a run that this one was started from.
    match record::asked(&argv_of(req)) {
        (Some(model), _) => cmd.env("AEON_FEEDBACK_MODEL", model),
        _ => cmd.env_remove("AEON_FEEDBACK_MODEL"),
    };
    (cmd, inherit)
}

pub(super) fn argv_of(req: &RunRequest) -> Vec<String> {
    let words: Vec<_> = std::iter::once(&req.program)
        .chain(&req.args)
        .map(|word| word.to_string_lossy())
        .collect();
    let words = crate::secrets::args(&words);
    words.iter().map(|word| log::bound_command(word)).collect()
}

pub(super) fn command_line(req: &RunRequest) -> String {
    log::bound_command(&argv_of(req).join(" "))
}

pub(super) fn validate(req: &RunRequest) -> io::Result<()> {
    if req
        .accept
        .as_ref()
        .is_some_and(|cmd| cmd.trim().is_empty() || cmd.contains('\0') || cmd.len() > 32768)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid acceptance command",
        ));
    }
    check_id("agent", &req.agent)?;
    check_id("task", &req.task)?;
    check_id("run-id", &req.run_id)?;
    if req.program.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "missing command",
        ));
    }
    if req.log_dir.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "missing log directory",
        ));
    }
    if req.error_patterns.len() > 64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "too many error patterns",
        ));
    }
    for pattern in &req.error_patterns {
        if pattern.len() > 256 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "error pattern is too long",
            ));
        }
    }
    Ok(())
}

fn check_id(name: &str, value: &str) -> io::Result<()> {
    if value.is_empty() || value.len() > 256 || value.chars().any(|ch| ch.is_control()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{name} must be 1 to 256 characters without controls"),
        ));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::BTreeMap;

    pub(crate) fn req(stdin: Input) -> RunRequest {
        RunRequest {
            agent: "a".into(),
            task: "t".into(),
            run_id: "r".into(),
            log_dir: PathBuf::from("logs"),
            prompt: None,
            accept: None,
            limits: watchdog::Limits::default(),
            timeout: None,
            program: "agent-cli".into(),
            args: vec!["--x".into()],
            error_patterns: vec![],
            stdin,
            stop_on_tui: false,
        }
    }

    #[test]
    fn children_never_get_a_terminal_for_stdin() {
        // Bench and tune: the null device whatever aeon's own stdin is.
        for tty in [true, false] {
            let (_, inherit) = child_command(&req(Input::Null), Path::new("."), tty);
            assert!(!inherit);
        }
        // `aeon run`: a piped prompt passes through, a terminal never does.
        assert!(child_command(&req(Input::Piped), Path::new("."), false).1);
        assert!(!child_command(&req(Input::Piped), Path::new("."), true).1);
    }

    #[test]
    fn a_bare_name_finds_its_command_script_unless_there_is_a_program() {
        let root = crate::scratch::test_dir("script");
        let dirs = ["a", "b", "c"].map(|d| root.join(d));
        for (dir, file) in [
            (0, "other.txt"),
            (1, "tool.cmd"),
            (2, "tool.bat"),
            (1, "old.bat"),
            (0, "both.cmd"),
            (2, "both.exe"),
        ] {
            std::fs::create_dir_all(&dirs[dir]).unwrap();
            std::fs::write(dirs[dir].join(file), "").unwrap();
        }
        let find = |name: &str| script(name.as_ref(), dirs.clone().into_iter());
        assert_eq!(find("tool"), Some(dirs[1].join("tool.cmd")));
        assert_eq!(find("old"), Some(dirs[1].join("old.bat")));
        for name in [
            "both", "missing", "other", "", "tool.cmd", "./tool", "b\\tool",
        ] {
            assert_eq!(find(name), None, "{name}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The command that starts is the script where Windows would find none.
    #[cfg(windows)]
    #[test]
    fn a_child_command_is_the_script_on_path() {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut req = req(Input::Null);
        for name in ["npm", "cmd"] {
            req.program = name.into();
            let (cmd, _) = child_command(&req, Path::new("."), false);
            let script = script(name.as_ref(), std::env::split_paths(&path));
            let expected = script.map_or(name.into(), PathBuf::into_os_string);
            assert_eq!(cmd.get_program(), expected);
        }
    }

    #[test]
    fn python_children_write_utf8_whatever_the_console_code_page() {
        let (cmd, _) = child_command(&req(Input::Null), Path::new("."), false);
        let envs: BTreeMap<_, _> = cmd
            .get_envs()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_owned())))
            .collect();
        assert_eq!(envs["PYTHONUTF8"].as_deref(), Some(OsStr::new("1")));
        assert_eq!(
            envs["PYTHONIOENCODING"].as_deref(),
            Some(OsStr::new("utf-8"))
        );
    }

    /// What it records stays in the ledger of its run, whatever home folder it
    /// has and whatever becomes of the settings meanwhile.
    #[test]
    fn a_child_gets_the_ledger_that_the_settings_name() {
        let home = crate::scratch::test_dir("child-settings");
        let _trial = crate::settings::tests::trial(&home, "[ledger]\nfolder = ~");
        let (cmd, _) = child_command(&req(Input::Null), Path::new("."), false);
        let named = (crate::settings::LEDGER.as_ref(), Some(home.as_os_str()));
        assert!(cmd.get_envs().any(|env| env == named));
    }

    #[test]
    fn a_child_sees_its_task_in_one_variable() {
        let mut req = req(Input::Null);
        req.task = "T1761-task".into();
        req.agent = "AgentA".into();
        req.args = vec!["--model".into(), "model-a".into()];
        let (cmd, _) = child_command(&req, Path::new("."), false);
        let named: Vec<_> = cmd
            .get_envs()
            .filter(|(_, v)| *v == Some(OsStr::new("T1761-task")))
            .map(|(k, _)| k)
            .collect();
        assert_eq!(named, ["AEON_TASK"]);
        for (key, value) in [
            ("AEON_FEEDBACK_AGENT", "AgentA"),
            ("AEON_FEEDBACK_MODEL", "model-a"),
        ] {
            assert!(
                cmd.get_envs()
                    .any(|(k, v)| k == key && v == Some(OsStr::new(value)))
            );
        }
        req.args.clear();
        let (cmd, _) = child_command(&req, Path::new("."), false);
        assert!(
            cmd.get_envs()
                .any(|(k, v)| k == "AEON_FEEDBACK_MODEL" && v.is_none()),
            "the model of an outer run is not passed on"
        );
    }

    #[test]
    fn children_get_no_browser_through_their_environment() {
        let (cmd, _) = child_command(&req(Input::Null), Path::new("."), false);
        let envs: BTreeMap<_, _> = cmd
            .get_envs()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_owned())))
            .collect();
        for key in ["BROWSER", "GH_BROWSER"] {
            // One program, no arguments (Python 3.12 runs the whole value).
            let noop = Path::new(envs[key].as_deref().unwrap());
            let name = if cfg!(windows) { "true.exe" } else { "true" };
            assert_eq!(noop.file_name().unwrap(), name, "{key}");
            assert_eq!(noop.is_absolute(), cfg!(windows));
        }
        if cfg!(unix) {
            assert_eq!(envs["DISPLAY"], None);
            assert_eq!(envs["WAYLAND_DISPLAY"], None);
        }
        assert_eq!(cmd.get_program(), "agent-cli");
    }

    /// Git may be installed for one user or on another drive.
    #[test]
    fn the_no_op_program_is_found_by_the_git_on_path() {
        let root = crate::scratch::test_dir("git-true");
        let file = |name: &str| {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
            path
        };
        let find = |dirs: &[&str]| git_true(dirs.iter().map(|dir| root.join(dir)));
        file("alone/cmd/git.exe");
        let noop = file("Git/usr/bin/true.exe");
        for dir in ["Git/cmd", "Git/mingw64/bin"] {
            assert_eq!(find(&[dir]), None, "no git there");
            file(&format!("{dir}/git.exe"));
            assert_eq!(find(&["none", "alone/cmd", dir]), Some(noop.clone()));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tui_start_sequences_are_recognised() {
        assert!(opens_tui(b"\x1b]0;grok\x07\x1b[?1049h\x1b[?25l"));
        assert!(opens_tui(b"x\x1b[?47h"));
        assert!(!opens_tui(b"plain output \x1b[1m bold \x1b[?25l"));
    }
}
