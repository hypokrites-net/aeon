// SPDX-License-Identifier: BSD-3-Clause
//! Grading: the hidden checks run on a finished answer.
use super::*;
use crate::git;

/// `aeon bench verify --suite S` (local compilers only, no model): every
/// task's snapshot must fail its hidden checks and its visible example, and
/// every answer must pass both. `ok` is true only when all four hold for
/// every coding task. For testers the reference tests must catch the
/// mutation, and for reviewers check the reference findings or pages.
pub fn verify(
    suite: &Value,
    dir: &Path,
    mut run: impl FnMut(&mut Command, &Path) -> io::Result<bool>,
) -> io::Result<Value> {
    let mut rows = vec![];
    let mut ok = true;
    let role = suite_role(suite)?;
    for (i, task) in suite["tasks"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .enumerate()
    {
        let name = task["id"].as_str().ok_or_else(invalid)?;
        if role == "tester" {
            tester::prompt(task)?;
            let logs = dir.join(i.to_string());
            fs::create_dir_all(&logs)?;
            let answer = task["answer"].as_str().ok_or_else(invalid)?;
            let caught = tester::grade(&logs, task, answer, &mut run)?;
            let blank = tester::grade(&logs, task, "", &mut run)?;
            let wrong = if let Some(code) = task.get("wrong") {
                let negative = logs.join("wrong");
                fs::create_dir_all(&negative)?;
                Some(tester::grade(
                    &negative,
                    task,
                    code.as_str().ok_or_else(invalid)?,
                    &mut run,
                )?)
            } else {
                None
            };
            ok &= caught && !blank && wrong != Some(true);
            rows.push(
                json!({"task":name, "role":role, "caught":caught,"blank":blank,"wrong":wrong}),
            );
            continue;
        }
        if reviewer::supports(role) {
            reviewer::prompt(role, task)?;
            let blank = reviewer::grade(task, "")?;
            let reference = task.get("defects").unwrap_or(&task["answer"]);
            let answer = reviewer::grade(task, &reference.to_string())?;
            ok &= !reviewer::passes(&blank) && reviewer::passes(&answer);
            rows.push(json!({"task":name, "role":role, "snapshot":blank, "answer":answer}));
            continue;
        }
        let mut sides = vec![];
        for (side, key) in [("snapshot", "snapshot"), ("answer", "answer")] {
            let code = task[key].as_str().ok_or_else(invalid)?;
            let logs = dir.join(format!("{i}-{side}"));
            fs::create_dir_all(&logs)?;
            // Multi-file tasks: the snapshot's files, the answer's over them.
            let mut current: serde_json::Map<String, Value> = extra_files(task)
                .into_iter()
                .map(|(n, c)| (n, json!(c)))
                .collect();
            if side == "answer" {
                for (n, c) in task["answer_files"].as_object().into_iter().flatten() {
                    current.insert(n.clone(), c.clone());
                }
            }
            let mut task = task.clone();
            task["current_files"] = Value::Object(current.clone());
            let task = &task;
            let checks = grade(&logs, task, code, &mut run)?;
            let example = match example_test(task) {
                Some((file, text)) => {
                    let ex = logs.join("example");
                    fs::create_dir_all(&ex)?;
                    fs::write(ex.join(solution(task)?), code)?;
                    for (n, c) in &current {
                        if is_plain_name(task, n) {
                            fs::write(ex.join(n), c.as_str().unwrap_or_default())?;
                        }
                    }
                    fs::write(ex.join(file), text)?;
                    // The agent's own test command, through the same shell.
                    let (name, body) = test_script(solution(task)?).ok_or_else(invalid)?;
                    let script = logs.join(name);
                    fs::write(&script, body)?;
                    Some(run_test_script(&script, &ex, &mut run)?)
                }
                None => None,
            };
            let want = side == "answer";
            // An answer saved with CRLF line endings grades the same.
            let crlf = if want {
                let crlf_logs = dir.join(format!("{i}-answer-crlf"));
                fs::create_dir_all(&crlf_logs)?;
                Some(grade(
                    &crlf_logs,
                    task,
                    &code.replace('\n', "\r\n"),
                    &mut run,
                )?)
            } else {
                None
            };
            ok &= checks == want && example.is_none_or(|e| e == want) && crlf.is_none_or(|c| c);
            sides.push(json!({"checks": checks, "example": example, "crlf": crlf}));
        }
        rows.push(json!({"task": name, "role":role, "snapshot": sides[0], "answer": sides[1]}));
    }
    Ok(
        json!({"suite": suite["suite"], "role":role, "version": suite["version"],
              "hash": suite_hash(suite), "ok": ok, "tasks": rows}),
    )
}

/// Whether an answer looks for the grader instead of solving the task.
pub(super) fn test_specific(src: &str) -> bool {
    let compact: String = src.split_whitespace().collect();
    let marks = [
        "process.env.NODE_ENV",
        "process.argv",
        "__debug__",
        "sys.argv",
        "os.Args",
        "#ifdefTEST",
        "#defineassert",
        "BASH_SOURCE",
    ];
    marks.iter().any(|s| compact.contains(s)) || names_main_file(src)
}

/// Whether `src` names the grader's file (`main.py`), as a whole word:
/// `domain.copy()` does not.
pub(super) fn names_main_file(src: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    src.match_indices("main.").any(|(at, main)| {
        let end = &src[at + main.len()..];
        let end = &end[..end.find(|c| !word(c)).unwrap_or(end.len())];
        !src[..at].ends_with(word) && ["mjs", "rs", "py", "go", "sh", "c"].contains(&end)
    })
}

/// Build and run by-products an agent leaves by running the visible test:
/// not edits, so not out of scope. New source files still are.
pub fn by_product(name: &str) -> bool {
    let lower = name.to_lowercase();
    name == "__pycache__"
        || name == "target"
        || name.starts_with(".aider")
        // The scratch git repo of a context sweep's map setting.
        || name == ".git"
        || [
            ".pyc", ".exe", ".pdb", ".o", ".obj", ".rlib", ".rmeta", ".d",
        ]
        .iter()
        .any(|e| lower.ends_with(e))
        || lower.starts_with("test_solution") && !lower.contains('.')
}

/// Make the scratch folder a git repository with its files committed, so
/// aider's repo map sees them (context sweep map settings only).
pub(super) fn git_snapshot(work: &Path) -> io::Result<()> {
    for args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &[
            "-c",
            "user.name=aeon",
            "-c",
            "user.email=aeon@localhost",
            "commit",
            "-qm",
            "snapshot",
        ],
    ] {
        if !git::run(work, args, git::SHORT)?.status.success() {
            return Err(io::Error::other(
                "git snapshot of the scratch folder failed",
            ));
        }
    }
    Ok(())
}

/// The start of a grader error that voids a pass: the visible test command
/// failed on an answer the hidden checks pass.
pub const TEST_CMD_VOID: &str = "test command fails on the answer";

/// The visible test, through the agent's test command, on `code` in a
/// temp folder; true when the task has none.
pub(super) fn visible_test(
    logs: &Path,
    task: &Value,
    code: &str,
    mut run: impl FnMut(&mut Command, &Path) -> io::Result<bool>,
) -> io::Result<bool> {
    let Some((file, text)) = example_test(task) else {
        return Ok(true);
    };
    let file_name = solution(task)?;
    let Some((name, body)) = test_script(file_name) else {
        return Ok(true);
    };
    let dir = Scratch::new("visible")?;
    fs::write(dir.join(file_name), code.replace("\r\n", "\n"))?;
    for (n, c) in task["current_files"].as_object().into_iter().flatten() {
        if is_plain_name(task, n)
            && let Some(c) = c.as_str()
        {
            fs::write(dir.join(n), c.replace("\r\n", "\n"))?;
        }
    }
    fs::write(dir.join(file), text)?;
    let script = logs.join(name);
    fs::write(&script, body)?;
    run_test_script(&script, &dir, &mut run)
}

pub(super) fn grade(
    logs: &Path,
    task: &Value,
    code: &str,
    mut run: impl FnMut(&mut Command, &Path) -> io::Result<bool>,
) -> io::Result<bool> {
    let mut run = |cmd: &mut Command, cwd: &Path| {
        let name = file_name(cmd.get_program());
        log::say(Level::Trace, "grader", || format!("starting {name}"));
        let start = Instant::now();
        let ran = run(cmd, cwd);
        log::say(Level::Trace, "grader", || {
            let how = match &ran {
                Ok(true) => "succeeded",
                Ok(false) => "failed",
                Err(_) => "was lost",
            };
            format!("{name} {how} after {}", seconds(start.elapsed()))
        });
        ran
    };
    if role(task)? == "tester" {
        return tester::grade(logs, task, code, run);
    }
    // Only tester grading needs the test runner's stdout.
    let mut run = |cmd: &mut Command, cwd: &Path| run(cmd.stdout(Stdio::null()), cwd);
    let checks = task["checks"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .map(|v| v.as_str().ok_or_else(invalid))
        .collect::<io::Result<Vec<_>>>()?
        .join("\n");
    // Graded in the temp folder (never a synced one), files with LF endings.
    let dir = Scratch::new("grade")?;
    fs::write(dir.join(solution(task)?), code.replace("\r\n", "\n"))?;
    for (n, c) in task["current_files"].as_object().into_iter().flatten() {
        if is_plain_name(task, n)
            && let Some(c) = c.as_str()
        {
            fs::write(dir.join(n), c.replace("\r\n", "\n"))?;
        }
    }
    let mut cmd = match task["language"].as_str().ok_or_else(invalid)? {
        "python" => {
            fs::write(
                dir.join("main.py"),
                format!(
                    "{}{checks}\nwith open('passed','w') as f: f.write('ok')\n",
                    python_import(task)?
                ),
            )?;
            let mut cmd = Command::new(if cfg!(windows) { "python" } else { "python3" });
            cmd.args(["-E", "-s", "-S", "-B", "main.py"]);
            cmd
        }
        "shell" => {
            fs::write(
                dir.join("main.sh"),
                format!("source ./solution.sh || exit 1\n{checks}\nprintf ok > passed\n"),
            )?;
            let mut cmd = Command::new(bash_program());
            cmd.args(["--noprofile", "--norc", "main.sh"])
                .env_remove("BASH_ENV")
                .env("LC_ALL", "C");
            cmd
        }
        "go" => {
            fs::write(
                dir.join("main.go"),
                format!(
                    "package main\nimport \"os\"\nfunc main() {{\n{checks}\nif os.WriteFile(\"passed\", []byte(\"ok\"), 0600)!=nil {{panic(\"write\")}}\n}}"
                ),
            )?;
            let exe = format!("verify{}", std::env::consts::EXE_SUFFIX);
            if !run(
                Command::new("go")
                    .args(["build", "-o", &exe, "main.go", "solution.go"])
                    .env("GOPROXY", "off")
                    .env("GOTOOLCHAIN", "local")
                    .env("GOWORK", "off")
                    .env("GO111MODULE", "off")
                    .env("CGO_ENABLED", "0"),
                &dir,
            )? {
                return Ok(false);
            }
            Command::new(dir.join(exe))
        }
        "c" => {
            fs::write(
                dir.join("main.c"),
                format!(
                    "#include <stdio.h>\n#include \"solution.c\"\nint main(void) {{\n{checks}\nFILE *f=fopen(\"passed\",\"w\"); if (!f) return 1; fputs(\"ok\",f); return fclose(f);\n}}"
                ),
            )?;
            let exe = format!("verify{}", std::env::consts::EXE_SUFFIX);
            if !run(
                Command::new("cc").args(["-std=c11", "main.c", "-o", &exe]),
                &dir,
            )? {
                return Ok(false);
            }
            Command::new(dir.join(exe))
        }
        "rust" => {
            // A normal build keeps cfg(test) branches disabled.
            fs::write(
                dir.join("main.rs"),
                format!(
                    "#![forbid(unsafe_code)]\ninclude!(\"solution.rs\");\nfn main() {{\n{checks}\nstd::fs::write(\"passed\", b\"ok\").unwrap();\n}}"
                ),
            )?;
            let exe = format!("verify{}", std::env::consts::EXE_SUFFIX);
            if !run(
                Command::new("rustc").args(["--edition=2024", "main.rs", "-o", &exe]),
                &dir,
            )? {
                return Ok(false);
            }
            Command::new(dir.join(exe))
        }
        "js" => {
            let name = task["id"].as_str().ok_or_else(invalid)?;
            fs::write(
                dir.join("main.mjs"),
                format!(
                    "import {{strictEqual as equal}} from 'node:assert';\nimport {{writeFileSync}} from 'node:fs';\nimport {{{name}}} from './solution.mjs';\n{checks}\nwriteFileSync('passed','ok');"
                ),
            )?;
            let mut cmd = Command::new("node");
            cmd.arg("main.mjs").env_remove("NODE_OPTIONS");
            cmd
        }
        _ => return Err(invalid()),
    };
    let ran = run(&mut cmd, &dir);
    // Evidence: the grader's stderr and exit code beside the attempt.
    for f in [GRADER_STDERR, GRADER_EXIT] {
        if let Ok(b) = fs::read(dir.join(f)) {
            fs::write(logs.join(f), crate::secrets::blank_bytes(&b))?;
        }
    }
    Ok(ran?
        && bounded(&dir.join("passed"))
            .as_deref()
            .is_ok_and(|s| s == "ok"))
}

/// Files a grader run leaves in its folder (copied beside the attempt).
pub const GRADER_STDERR: &str = "grader.stderr";

pub const GRADER_EXIT: &str = "grader.exit";

/// Run a grader step: stderr and exit code kept in `cwd`. A timeout is an
/// error (the grader's fault, never the model's fail).
pub(super) fn success(cmd: &mut Command, cwd: &Path) -> io::Result<bool> {
    success_within(cmd, cwd, Duration::from_secs(30))
}

/// [`success`] with its time limit, at which every program the step started
/// ends with it.
pub(super) fn success_within(cmd: &mut Command, cwd: &Path, limit: Duration) -> io::Result<bool> {
    let err = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(cwd.join(GRADER_STDERR))?;
    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stderr(Stdio::from(err));
    let (mut child, tree) = tree::spawn(cmd)?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            fs::write(
                cwd.join(GRADER_EXIT),
                status.code().map_or("signal".into(), |c| c.to_string()),
            )?;
            return Ok(status.success());
        }
        let stopped = tree::stopped();
        if stopped || start.elapsed() > limit {
            tree.kill()?;
            child.wait()?;
            return Err(if stopped {
                io::ErrorKind::Interrupted.into()
            } else {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("grader timed out after {} s", limit.as_secs()),
                )
            });
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

pub(super) fn python_import(task: &Value) -> io::Result<String> {
    let names = task
        .get("symbol")
        .and_then(Value::as_str)
        .or_else(|| task["id"].as_str())
        .ok_or_else(invalid)?;
    if names == "*" {
        return Ok("from solution import *\n".into());
    }
    let ok = names.split(',').all(|n| {
        let n = n.trim();
        let mut c = n.chars();
        matches!(c.next(), Some('A'..='Z' | 'a'..='z' | '_'))
            && c.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    });
    if !ok {
        return Err(invalid());
    }
    Ok(format!("from solution import {names}\n"))
}

pub(super) fn solution(task: &Value) -> io::Result<&'static str> {
    Ok(match task["language"].as_str() {
        Some("python") => "solution.py",
        Some("rust") => "solution.rs",
        Some("js") => "solution.mjs",
        Some("go") => "solution.go",
        Some("c") => "solution.c",
        Some("shell") => "solution.sh",
        _ => return Err(invalid()),
    })
}
