// SPDX-License-Identifier: BSD-3-Clause
//! How each agent's own program is started for an attempt, and what it may do.
use super::*;

/// What one headless launch needs to know.
pub struct Launch<'a> {
    pub prompt: &'a str,
    pub prompt_file: &'a Path,
    pub work: &'a Path,
    pub logs: &'a Path,
    pub file: &'a str,
    pub timeout: Duration,
    /// An aider model settings file ([`crate::prompt::tune::model_settings`]).
    pub settings: Option<&'a Path>,
    /// A multi-file task's other source files (names in `work`). Outside a
    /// context sweep they are in the chat, as dispatch passes its files:
    /// aider edits only the files it was given.
    pub extra: &'a [String],
    /// A context-sweep setting with the task's neighbour files and its
    /// visible test (file names in `work`).
    pub context: Option<(
        &'a crate::prompt::context::Setting,
        &'a [String],
        Option<&'a str>,
    )>,
}

impl Launch<'static> {
    pub(super) fn probe(timeout: Duration) -> Self {
        Launch {
            prompt: "",
            prompt_file: Path::new("prompt.md"),
            work: Path::new("."),
            logs: Path::new("."),
            file: "solution.py",
            timeout,
            settings: None,
            extra: &[],
            context: None,
        }
    }
}

/// An agent CLI's non-interactive command line: the program (its `*_BIN`
/// variable, else the name on PATH) and its headless flags, with the model. None for an
/// agent with no known headless mode or no model to pass.
pub fn agent_launch(agent: &str, model: &str, l: &Launch) -> Option<(OsString, Vec<OsString>)> {
    launch_args(agent, model, l, true)
}

pub(super) fn launch_args(
    agent: &str,
    model: &str,
    l: &Launch,
    auto_test: bool,
) -> Option<(OsString, Vec<OsString>)> {
    headless(agent, model, l, auto_test, false)
}

pub(super) fn headless(
    agent: &str,
    model: &str,
    l: &Launch,
    auto_test: bool,
    allow_default: bool,
) -> Option<(OsString, Vec<OsString>)> {
    let known = !model.is_empty() && model != "unknown";
    let path = |p: &Path| p.as_os_str().to_owned();
    let (bin, default, args): (&str, &str, Vec<OsString>) = match agent {
        // `codex exec -m M -s workspace-write -C DIR`; the
        // scratch folder is no git repo, hence --skip-git-repo-check.
        "Codex" if known || allow_default => (
            "CODEX_BIN",
            "codex",
            [
                vec![OsString::from("exec")],
                l.context.map(|c| c.0.codex_args()).unwrap_or_default(),
                if known {
                    vec!["-m".into(), model.into()]
                } else {
                    vec![]
                },
            ]
            .concat()
            .into_iter()
            .chain([
                "-s".into(),
                "workspace-write".into(),
                "--skip-git-repo-check".into(),
                "-C".into(),
                path(l.work),
                l.prompt.into(),
            ])
            .collect(),
        ),
        // --prompt-file runs one prompt and exits (no TUI).
        "Grok" if known || allow_default => (
            "GROK_BIN",
            "grok",
            (if known { vec!["-m", model] } else { vec![] })
                .into_iter()
                .chain([
                    "--prompt-file",
                    &l.prompt_file.to_string_lossy(),
                    "--cwd",
                    &l.work.to_string_lossy(),
                    "--permission-mode",
                    "acceptEdits",
                    "--allow",
                    "Write",
                    "--allow",
                    "Edit",
                    "--no-memory",
                ])
                .map(OsString::from)
                .chain(test_commands(l.file, l.logs).into_iter().flat_map(|cmd| {
                    [
                        "--allow".into(),
                        format!("Bash({cmd})").into(),
                        "--allow".into(),
                        format!("Bash({cmd}; echo EXIT:$?)").into(),
                    ]
                }))
                .collect(),
        ),
        // -p with accept-edits, sandbox and a print timeout.
        "Gemini-AG" => {
            let mut a: Vec<OsString> = vec![];
            if known {
                a.extend(["--model".into(), model.into()]);
            }
            for s in [
                "--mode".to_owned(),
                "accept-edits".into(),
                "--sandbox".into(),
                "--settings".into(),
                agy_settings(l),
                "--add-dir".into(),
                l.work.to_string_lossy().into_owned(),
                "--add-dir".into(),
                l.logs.to_string_lossy().into_owned(),
                "--print-timeout".into(),
                format!("{}s", l.timeout.as_secs() + 60),
                "-p".into(),
                // Avoid a separate file-read step for ordinary prompts. Leave
                // room for quoting and other arguments on Windows for sweeps.
                if !l.prompt.is_empty() && l.prompt.len() <= 12000 {
                    l.prompt.to_owned()
                } else {
                    format!(
                        "Follow the task in this file exactly: {}",
                        l.prompt_file.display()
                    )
                },
            ] {
                a.push(s.into());
            }
            ("AGY_BIN", "agy", a)
        }
        // aider with a message
        // file and --yes-always; --no-git since the scratch folder has none.
        a if a.ends_with("-OR") && known => {
            let mut v: Vec<OsString> = vec![
                "--model".into(),
                model.into(),
                "--message-file".into(),
                path(l.prompt_file),
                l.file.into(),
            ];
            let git = l.context.is_some_and(|c| c.0.needs_git());
            for f in [
                "--yes-always",
                // A sweep's map setting runs in a scratch git repo: aider maps
                // only a repository's files.
                if git { "--no-gitignore" } else { "--no-git" },
                "--no-gitignore",
                "--no-auto-commits",
                "--no-dirty-commits",
                "--no-suggest-shell-commands",
                "--no-detect-urls",
                "--no-check-update",
                "--no-show-release-notes",
                "--analytics-disable",
                "--no-show-model-warnings",
                "--no-pretty",
                "--no-stream",
                "--line-endings",
                "lf",
            ] {
                v.push(f.into());
            }
            // The same right as the others: run the visible test after edits.
            if auto_test && test_script(l.file).is_some() {
                let script = l.logs.join(test_script(l.file)?.0);
                v.extend([
                    "--auto-test".into(),
                    "--test-cmd".into(),
                    test_command(&script).into(),
                ]);
            }
            // The model's own settings
            // (edit format, repo map, provider routing).
            if let Some(f) = l.settings {
                // Resolve against the caller's directory, as the fingerprint
                // does. Aider starts in the per-attempt scratch directory.
                v.extend([
                    "--model-settings-file".into(),
                    std::path::absolute(f).ok()?.into_os_string(),
                ]);
            }
            match l.context {
                Some((c, extras, example)) => v.extend(c.aider_args(extras, example)),
                // `--file`, not positional: aider's FILE list is one
                // positional group, already given the solution file.
                None => {
                    for f in l.extra {
                        v.extend(["--file".into(), f.into()]);
                    }
                }
            }
            v.extend([
                "--input-history-file".into(),
                path(&l.logs.join("aider.input.history")),
                "--chat-history-file".into(),
                path(&l.logs.join("aider.chat.md")),
            ]);
            ("AIDER_BIN", "aider", v)
        }
        _ => return None,
    };
    let program = std::env::var_os(bin)
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| default.into());
    Some((program, args))
}

/// Exact commands only. In particular, a Python or shell prefix would
/// also admit arbitrary programs, redirects and commands outside the task.
pub(super) fn test_commands(file: &str, logs: &Path) -> Vec<String> {
    let Some((name, _)) = test_script(file) else {
        return vec![];
    };
    let mut commands = vec![test_command(&logs.join(name))];
    let direct: &[&str] = match file {
        "solution.py" => &[
            "python test_solution.py",
            "python3 test_solution.py",
            "python3 -m py_compile solution.py",
        ],
        "solution.sh" => &["bash test_solution.sh", "sh test_solution.sh"],
        "solution.rs" => &[
            "rustc --edition=2024 test_solution.rs -o test_solution",
            "rustc --edition=2024 test_solution.rs -o test_solution.exe",
            "./test_solution",
            r".\test_solution.exe",
        ],
        _ => &[],
    };
    commands.extend(direct.iter().map(|c| c.to_string()));
    commands
}

pub(super) fn agy_settings(l: &Launch) -> String {
    let mut one: Vec<_> = test_commands(l.file, l.logs)
        .iter()
        .map(|cmd| regex_escape(cmd))
        .collect();
    // Read a local filename, without arbitrary switches, paths or shell syntax.
    one.push(if cfg!(windows) {
        r"(Get-ChildItem|Get-Location|dir|(Get-Content|type) [\w][\w.-]*( -Tail [0123456789]+)?)"
    } else {
        r"(ls|pwd|(cat|head|tail|wc)( -n)? [\w][\w.-]*)"
    }.into());
    let one = format!("({})", one.join("|"));
    let command = format!(r"command(regex:^{one}( ?(;|&&) ?{one})*(; echo EXIT:\$\?)?$)");
    json!({"permissions": {"allow": [command, "read_file(**)"]}}).to_string()
}

pub(super) fn regex_escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if r"\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// What a preflight may look at: no model call, nothing that can open a
/// browser. `home` is the user's home folder; `env` and `on_path` are
/// lookups so tests need no real environment.
pub struct Probe<'a> {
    pub home: &'a Path,
    pub env: &'a dyn Fn(&str) -> Option<String>,
    pub on_path: &'a dyn Fn(&str) -> bool,
}

/// The preflight of one agent before attempt 1: its CLI is found, its login
/// (or API key) is present, and the compilers the visible test and grader
/// need exist. Err names what is missing.
pub fn preflight(agent: &str, model: &str, p: &Probe) -> Result<(), String> {
    let l = Launch::probe(Duration::from_secs(60));
    let (program, _) = agent_launch(agent, model, &l)
        .ok_or_else(|| format!("{agent} has no headless launch for model {model}"))?;
    let prog = program.to_string_lossy().into_owned();
    if !(Path::new(&prog).is_file() || (p.on_path)(&prog)) {
        return Err(format!("{agent}: {prog} not found"));
    }
    check_login(agent, p)?;
    for tool in [if cfg!(windows) { "python" } else { "python3" }, "rustc"] {
        if !(p.on_path)(tool) {
            return Err(format!(
                "{tool} not found (the visible test and the grader need it)"
            ));
        }
    }
    Ok(())
}

pub(crate) fn check_login(agent: &str, p: &Probe) -> Result<(), String> {
    let login = match agent {
        "Codex" => p.home.join(".codex/auth.json").is_file(),
        "Grok" => p.home.join(".grok/auth.json").is_file(),
        "Gemini-AG" => {
            p.home.join(".gemini/google_accounts.json").is_file()
                || p.home.join(".gemini/oauth_creds.json").is_file()
        }
        a if a.ends_with("-OR") => (p.env)("OPENROUTER_API_KEY").is_some_and(|k| !k.is_empty()),
        _ => false,
    };
    if !login {
        return Err(format!(
            "{agent}: no login or API key found; a logged-out CLI may open a browser to log in, so nothing is launched"
        ));
    }
    Ok(())
}

/// Whether `name` is an executable on PATH.
pub fn on_path(name: &str) -> bool {
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT".into())
            .split(';')
            .map(str::to_lowercase)
            .collect()
    } else {
        vec![String::new()]
    };
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|d| {
            d.join(name).is_file() || exts.iter().any(|e| d.join(format!("{name}{e}")).is_file())
        })
    })
}

/// The bash every shell check and visible test runs under, by absolute
/// path on Windows: a bare `bash` there resolves to System32's WSL bash,
/// which fails CRLF scripts and sees another file system.
pub fn bash_program() -> &'static str {
    #[cfg(windows)]
    {
        static BASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        BASH.get_or_init(|| {
            let path = std::env::var_os("PATH").unwrap_or_default();
            find_bash(r"C:\Program Files\Git\bin\bash.exe", &path)
        })
    }
    #[cfg(not(windows))]
    "bash"
}

/// The bash of Git for Windows: `usual` where that is installed, else the one
/// beside a git.exe on `path`, which may name cmd, bin or mingw64/bin.
#[cfg(any(windows, test))]
pub(super) fn find_bash(usual: &str, path: &OsStr) -> String {
    if Path::new(usual).is_file() {
        return usual.to_owned();
    }
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute() && dir.join("git.exe").is_file())
        .find_map(|dir| {
            let mut homes = dir.ancestors().take(3);
            let exe = homes.find_map(|home| {
                let exe = home.join("bin").join("bash.exe");
                exe.is_file().then_some(exe)
            })?;
            // One spelling, whatever PATH uses: results name this program.
            exe.components()
                .collect::<PathBuf>()
                .to_str()
                .map(str::to_owned)
        })
        .unwrap_or_else(|| usual.to_owned())
}

/// The visible test as a script (file name, text), run in the work folder.
/// One script through one fixed shell ([`test_command`]), whatever shell
/// the agent's CLI would pick (aider uses PowerShell under a PowerShell
/// ancestor, where `&&` fails in 5.1).
pub fn test_script(file: &str) -> Option<(&'static str, String)> {
    let name = if cfg!(windows) { "test.cmd" } else { "test.sh" };
    let body = match file {
        "solution.py" => if cfg!(windows) {
            "python test_solution.py"
        } else {
            "python3 test_solution.py"
        }
        .to_owned(),
        "solution.sh" => format!("\"{}\" --noprofile --norc test_solution.sh", bash_program()),
        "test_solution.py" => if cfg!(windows) {"python -E -s -S -B runner.py"} else {"python3 -E -s -S -B runner.py"}.to_owned(),
        "test_solution.mjs" => "node runner.mjs".to_owned(),
        "test_solution.sh" => format!("\"{}\" --noprofile --norc runner.sh", bash_program()),
        tester::FILE => if cfg!(windows) {
            r"rustc --edition=2024 --test -Funsafe-code test_solution.rs -o test_solution.exe && .\test_solution.exe"
        } else {
            "rustc --edition=2024 --test -Funsafe-code test_solution.rs -o test_solution && ./test_solution"
        }
        .to_owned(),
        "solution.rs" => if cfg!(windows) {
            r"rustc --edition=2024 test_solution.rs -o test_solution.exe && .\test_solution.exe"
        } else {
            "rustc --edition=2024 test_solution.rs -o test_solution && ./test_solution"
        }
        .to_owned(),
        _ => return None,
    };
    Some((
        name,
        if cfg!(windows) {
            format!("@echo off\r\n{body}\r\n")
        } else {
            format!("set -e\n{body}\n")
        },
    ))
}

/// The command line that runs a [`test_script`] at `script` in the current
/// folder: `cmd /c "script"` on Windows, `sh 'script'` elsewhere.
pub fn test_command(script: &Path) -> String {
    if cfg!(windows) {
        format!("cmd /c \"{}\"", script.display())
    } else {
        format!("sh '{}'", script.display())
    }
}

/// The shell a [`test_command`] runs under, for the harness fingerprint.
pub const TEST_SHELL: &str = if cfg!(windows) { "cmd /c" } else { "sh" };

/// Run a [`test_script`] in `dir` through the same shell path as the agent.
pub(super) fn run_test_script(
    script: &Path,
    dir: &Path,
    run: &mut impl FnMut(&mut Command, &Path) -> io::Result<bool>,
) -> io::Result<bool> {
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.arg("/c").arg(script);
        c
    } else {
        let mut c = Command::new("sh");
        c.arg(script);
        c
    };
    run(cmd.stdout(Stdio::null()), dir)
}
