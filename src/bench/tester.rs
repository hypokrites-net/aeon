// SPDX-License-Identifier: BSD-3-Clause
//! Run the same behavioral tests against independently staged implementations.
use super::{
    GRADER_EXIT, GRADER_STDERR, Scratch, Value, bash_program, bounded, extra_files, invalid,
    solution,
};
use std::{
    collections::BTreeMap,
    fs, io,
    path::Path,
    process::{Command, Stdio},
};

pub(super) const FILE: &str = "test_solution.rs";
pub(super) const START: &str = "mod solution;\nuse solution::*;\n";
const REPEATS: usize = 3;

pub(super) struct Language {
    pub file: &'static str,
    pub start: &'static str,
    program: &'static str,
    args: &'static [&'static str],
    runner: &'static str,
}

// Keep the assertion and completion reporting outside the submitted file.
// Each check invokes the public API even on a clean control.
pub(super) fn language(task: &Value) -> io::Result<Language> {
    Ok(match task["language"].as_str() {
        Some("rust") => Language {
            file: FILE,
            start: START,
            program: "rustc",
            args: &[],
            runner: "",
        },
        Some("python") => Language {
            file: "test_solution.py",
            start: "def tests(check):\n    pass\n",
            program: if cfg!(windows) { "python" } else { "python3" },
            args: &["-E", "-s", "-S", "-B", "runner.py"],
            runner: r#"from solution import ENTRY as subject
from test_solution import tests

results = []
def check(expected, *args):
    actual = subject(*args)
    results.append(type(actual) is type(expected) and actual == expected)

tests(check)
for passed in results:
    print('ok' if passed else 'FAILED')
print('done')
raise SystemExit(0 if results and all(results) else 1)
"#,
        },
        Some("js") => Language {
            file: "test_solution.mjs",
            start: "export function tests(check) {\n}\n",
            program: "node",
            args: &["runner.mjs"],
            runner: r#"import { ENTRY as subject } from './solution.mjs';
import { tests } from './test_solution.mjs';
import { isDeepStrictEqual } from 'node:util';

const results = [];
tests((expected, ...args) => {
  results.push(isDeepStrictEqual(subject(...args), expected));
});
for (const passed of results) console.log(passed ? 'ok' : 'FAILED');
console.log('done');
process.exitCode = results.length && results.every(Boolean) ? 0 : 1;
"#,
        },
        Some("shell") => Language {
            file: "test_solution.sh",
            start: "tests() {\n    :\n}\n",
            program: bash_program(),
            args: &["--noprofile", "--norc", "runner.sh"],
            runner: r#"export LC_ALL=C
source ./solution.sh || exit 2
source ./test_solution.sh || exit 2
results=()
check() {
    local expected=$1 actual
    shift
    actual=$(ENTRY "$@") || exit 2
    if [[ $actual == "$expected" ]]; then
        results+=(ok)
    else
        results+=(FAILED)
    fi
}
tests || exit 2
set -- "${results[@]}"
printf '%s\n' "$@"
echo done
[[ $* != *FAILED* && $# -gt 0 ]]
"#,
        },
        _ => return Err(invalid()),
    })
}

impl Language {
    fn unavailable(&self, reason: impl std::fmt::Display) -> io::Error {
        io::Error::other(format!(
            "tester harness requires {} for {}: {reason}",
            self.program, self.file
        ))
    }

    fn run_error(&self, error: io::Error) -> io::Error {
        if matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
        ) {
            self.unavailable(error)
        } else {
            error
        }
    }

    fn probe(
        &self,
        run: &mut impl FnMut(&mut Command, &Path) -> io::Result<bool>,
    ) -> io::Result<()> {
        let dir = Scratch::new("tester")?;
        let mut cmd = Command::new(self.program);
        cmd.arg("--version")
            .stdout(Stdio::null())
            .env_remove("BASH_ENV")
            .env_remove("NODE_OPTIONS");
        if !run(&mut cmd, &dir).map_err(|e| self.unavailable(e))? {
            return Err(self.unavailable("version probe failed"));
        }
        Ok(())
    }

    pub fn runner(&self, task: &Value) -> io::Result<Option<(String, String)>> {
        let Some(name) = self.args.last() else {
            return Ok(None);
        };
        let entry = task["id"].as_str().ok_or_else(invalid)?;
        if entry.is_empty()
            || !entry
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_')
        {
            return Err(invalid());
        }
        Ok(Some((
            name.to_string(),
            self.runner.replace("ENTRY", entry),
        )))
    }
}

pub(super) fn preflight(
    suite: &Value,
    mut run: impl FnMut(&mut Command, &Path) -> io::Result<bool>,
) -> io::Result<()> {
    let mut checked = std::collections::BTreeSet::new();
    for task in suite["tasks"].as_array().ok_or_else(invalid)? {
        let lang = language(task)?;
        if checked.insert(lang.program) {
            lang.probe(&mut run)?;
        }
    }
    Ok(())
}

pub(super) fn prompt(task: &Value) -> io::Result<String> {
    let spec = task["task"].as_str().ok_or_else(invalid)?;
    let correct = task["correct"].as_str().ok_or_else(invalid)?;
    let lang = language(task)?;
    let file = lang.file;
    let instructions = if lang.file == FILE {
        "Keep the module import and add safe Rust #[test] functions. Build with rustc --edition=2024 --test test_solution.rs.".to_owned()
    } else {
        let usage = if task["language"] == "shell" {
            "check EXPECTED ARG... (stdout without trailing newlines, successful return required)"
        } else {
            "check(expected, ...arguments) with the expected return value first"
        };
        format!(
            "Fill in tests in the starter below. Call {usage} for {}. Each call runs the function. Run {} with the language interpreter. Do not print output.",
            task["id"].as_str().ok_or_else(invalid)?,
            lang.args.last().unwrap()
        )
    };
    let mut text = format!(
        "Write deterministic behavior tests. Edit only {file}. {instructions} \
         Use only the standard library, without inspecting source or using external resources. \
         All tests must pass on correct implementations including refactorings. \
         Each hidden defect, if any, must fail at least one test.\n\n{spec}\n\n{file}\n{}\n{}\n{correct}",
        lang.start,
        solution(task)?
    );
    for (name, body) in extra_files(task) {
        text.push_str(&format!("\n{name}\n{body}"));
    }
    Ok(text)
}

// A variant replaces only the files it names. Never carry an edit into the
// next variant or accept an additional path supplied by a variant.
struct Variant<'a> {
    label: String,
    correct: bool,
    files: BTreeMap<&'a str, &'a str>,
}

fn variants(task: &Value) -> io::Result<Vec<Variant<'_>>> {
    let main = solution(task)?;
    let mut files = BTreeMap::from([(main, task["correct"].as_str().ok_or_else(invalid)?)]);
    if let Some(extra) = task.get("files") {
        for (name, body) in extra.as_object().ok_or_else(invalid)? {
            if !super::is_plain_name(task, name)
                || name.starts_with("test_solution.")
                || name.starts_with("runner.")
            {
                return Err(invalid());
            }
            files.insert(name, body.as_str().ok_or_else(invalid)?);
        }
    }
    let mut out = vec![Variant {
        label: "correct".into(),
        correct: true,
        files: files.clone(),
    }];
    if let Some(defect) = task.get("defect") {
        let mut changed = files.clone();
        changed.insert(main, defect.as_str().ok_or_else(invalid)?);
        out.push(Variant {
            label: "defect".into(),
            correct: false,
            files: changed,
        });
    }
    for (key, correct) in [("refactors", true), ("defects", false)] {
        if let Some(list) = task.get(key) {
            for (index, patch) in list.as_array().ok_or_else(invalid)?.iter().enumerate() {
                let mut changed = files.clone();
                for (name, body) in patch.as_object().ok_or_else(invalid)? {
                    *changed.get_mut(name.as_str()).ok_or_else(invalid)? =
                        body.as_str().ok_or_else(invalid)?;
                }
                if out.iter().any(|v| v.files == changed) {
                    return Err(invalid());
                }
                out.push(Variant {
                    label: format!("{key}-{index}"),
                    correct,
                    files: changed,
                });
            }
        }
    }
    if out.len() < 2 {
        return Err(invalid());
    }
    Ok(out)
}

// Libtest can fail without finishing (a crash, abort or explicit exit). Require
// a complete test report and compare individual outcomes, not just exit codes.
fn results(output: &str, correct: bool) -> Option<Vec<(&str, bool)>> {
    let summary = output.trim_end().lines().next_back()?;
    let expected = if correct { "ok" } else { "FAILED" };
    if !summary.starts_with(&format!("test result: {expected}. ")) {
        return None;
    }
    let mut tests = vec![];
    for line in output.lines().take_while(|line| *line != "failures:") {
        if let Some((name, status)) = line
            .strip_prefix("test ")
            .and_then(|s| s.rsplit_once(" ... "))
        {
            match status {
                "ok" | "FAILED" => tests.push((name, status == "ok")),
                _ => {}
            }
        }
    }
    (!tests.is_empty() && tests.iter().all(|(_, passed)| *passed) == correct).then_some(tests)
}

fn script_results(output: &str, correct: bool) -> Option<Vec<(String, bool)>> {
    let mut lines = output.lines();
    if lines.next_back()? != "done" {
        return None;
    }
    let mut tests = vec![];
    for (i, line) in lines.enumerate() {
        let passed = match line {
            "ok" => true,
            "FAILED" => false,
            _ => return None,
        };
        tests.push((i.to_string(), passed));
    }
    (!tests.is_empty() && tests.iter().all(|(_, passed)| *passed) == correct).then_some(tests)
}

pub(super) fn grade(
    logs: &Path,
    task: &Value,
    code: &str,
    mut run: impl FnMut(&mut Command, &Path) -> io::Result<bool>,
) -> io::Result<bool> {
    let lang = language(task)?;
    let runner = lang.runner(task)?;
    let code = code.replace("\r\n", "\n");
    // A guard against obvious shortcuts, not a sandbox.
    let compact: String = code.split_whitespace().collect();
    if compact.is_empty()
        || [
            "include_str!",
            "include_bytes!",
            "include!",
            "readFile",
            "inspect.",
            "open(",
            "solution.sh",
            "declare-f",
            "toString(",
        ]
        .iter()
        .any(|pattern| compact.contains(pattern))
    {
        return Ok(false);
    }
    let mut names = vec![];
    for variant in variants(task)? {
        let correct = variant.correct;
        let side = variant.label;
        let dir = Scratch::new("tester")?;
        let stage = |cwd: &Path| -> io::Result<()> {
            for (name, body) in &variant.files {
                fs::write(cwd.join(name), body)?;
            }
            if let Some((name, body)) = &runner {
                fs::write(cwd.join(name), body)?;
            }
            fs::write(cwd.join(lang.file), &code)
        };
        let exe = format!("verify{}", std::env::consts::EXE_SUFFIX);
        if runner.is_none() {
            stage(&dir)?;
            let compiled = run(
                Command::new(lang.program)
                    .args([
                        "--edition=2024",
                        "--test",
                        "-Funsafe-code",
                        FILE,
                        "-o",
                        &exe,
                    ])
                    .stdout(Stdio::null()),
                &dir,
            )
            .map_err(|e| lang.run_error(e))?;
            if !compiled {
                if let Ok(stderr) = bounded(&dir.join(GRADER_STDERR)) {
                    fs::write(logs.join(GRADER_STDERR), crate::secrets::blank(&stderr))?;
                }
                return Ok(false);
            }
            for name in variant.files.keys() {
                fs::remove_file(dir.join(name))?;
            }
        }
        let mut first = None;
        for i in 0..REPEATS {
            let cwd = dir.join(i.to_string());
            fs::create_dir(&cwd)?;
            let output = cwd.join("stdout");
            let mut cmd = if runner.is_some() {
                stage(&cwd)?;
                let mut cmd = Command::new(lang.program);
                cmd.args(lang.args)
                    .env_remove("BASH_ENV")
                    .env_remove("NODE_OPTIONS");
                cmd
            } else {
                let mut cmd = Command::new(dir.join(&exe));
                cmd.args(["--test-threads=1", "--color=never", "--format=pretty"]);
                cmd
            };
            let success = match run(cmd.stdout(fs::File::create(&output)?), &cwd) {
                Err(e) if e.kind() == io::ErrorKind::TimedOut => return Ok(false),
                result => result.map_err(|e| lang.run_error(e))?,
            };
            let exit = bounded(&cwd.join(GRADER_EXIT))?;
            let stdout = bounded(&output).unwrap_or_default();
            // Offline verification can enter grade without batch preflight.
            // A disabled launcher may start, emit UTF-16 and exit unsuccessfully.
            if runner.is_some() && !success && (stdout.is_empty() || stdout.contains('\0')) {
                lang.probe(&mut run)?;
            }
            let shown = crate::secrets::blank(&stdout);
            fs::write(logs.join(format!("{side}-{i}.stdout")), shown)?;
            let expected_exit = if correct {
                "0"
            } else if runner.is_some() {
                "1"
            } else {
                "101"
            };
            if success != correct || exit != expected_exit {
                return Ok(false);
            }
            let report = if runner.is_some() {
                script_results(&stdout, correct)
            } else {
                results(&stdout, correct)
                    .map(|v| v.into_iter().map(|(n, p)| (n.to_owned(), p)).collect())
            };
            let Some(tests) = report else {
                return Ok(false);
            };
            if names.is_empty() {
                names = tests.iter().map(|(name, _)| name.clone()).collect();
            }
            if !tests.iter().map(|(name, _)| name).eq(&names) {
                return Ok(false);
            }
            let outcomes: Vec<bool> = tests.iter().map(|(_, passed)| *passed).collect();
            if first.get_or_insert_with(|| outcomes.clone()) != &outcomes {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn missing_or_refused_program_is_a_harness_error() {
        for name in ["rust", "python", "shell", "js"] {
            let task = json!({"language":name});
            let lang = language(&task).unwrap();
            let suite = json!({"tasks":[task, task]});
            let mut probes = 0;
            preflight(&suite, |cmd, _| {
                probes += 1;
                assert_eq!(cmd.get_program(), lang.program);
                assert_eq!(cmd.get_args().next().unwrap(), "--version");
                Ok(true)
            })
            .unwrap();
            assert_eq!(probes, 1);
            for kind in [io::ErrorKind::NotFound, io::ErrorKind::PermissionDenied] {
                let error = preflight(&suite, |_, _| Err(kind.into())).unwrap_err();
                assert!(error.to_string().contains(lang.program));
            }
            assert!(preflight(&suite, |_, _| Ok(false)).is_err());
        }
    }

    #[test]
    fn refused_shell_launcher_is_not_a_wrong_answer() {
        let task = json!({"id":"greet","language":"shell","correct":"greet() { echo hi; }",
            "defects":[{"solution.sh":"greet() { echo hello; }"}]});
        let logs = Scratch::new("tester").unwrap();
        let err = grade(&logs, &task, "tests() { check hi; }", |_, dir| {
            fs::write(dir.join("stdout"), b"w\0s\0l\0")?;
            fs::write(dir.join(GRADER_EXIT), "1")?;
            Ok(false)
        })
        .unwrap_err();
        assert!(err.to_string().contains("tester harness requires"));
    }

    #[test]
    fn all_patches_start_from_the_original_and_refactors_must_pass() {
        let task = json!({"id":"total","language":"python","correct":"base",
            "files":{"items.py":"items"},
            "refactors":[{"items.py":"equivalent"}],
            "defects":[{"solution.py":"first"},{"items.py":"second"}]});
        let logs = Scratch::new("tester").unwrap();
        for rejected in [None, Some("equivalent"), Some("second")] {
            let mut runs = 0;
            let ok = grade(&logs, &task, "def tests(check): check(1)", |_, dir| {
                let main = bounded(&dir.join("solution.py"))?;
                let helper = bounded(&dir.join("items.py"))?;
                let (name, correct) = match (main.as_str(), helper.as_str()) {
                    ("base", "items") => ("original", true),
                    ("base", "equivalent") => ("equivalent", true),
                    ("first", "items") => ("first", false),
                    ("base", "second") => ("second", false),
                    _ => panic!("patch leaked across runs"),
                };
                runs += 1;
                let passes = correct != (rejected == Some(name));
                fs::write(
                    dir.join("stdout"),
                    if passes {
                        "ok\ndone\n"
                    } else {
                        "FAILED\ndone\n"
                    },
                )?;
                fs::write(dir.join(GRADER_EXIT), if passes { "0" } else { "1" })?;
                Ok(passes)
            })
            .unwrap();
            assert_eq!(ok, rejected.is_none());
            if ok {
                assert_eq!(runs, 4 * REPEATS);
            }
        }
    }

    #[test]
    fn a_variant_that_changes_nothing_is_refused() {
        let task = json!({"id":"total","language":"python","correct":"base",
            "files":{"items.py":"items"},
            "refactors":[{"items.py":"items"}], "defects":[{"solution.py":"first"}]});
        assert!(variants(&task).is_err());
    }

    #[test]
    fn a_program_that_may_not_run_is_no_wrong_answer() {
        let task = json!({"id":"greet","language":"python","correct":"base",
            "defects":[{"solution.py":"first"}]});
        for kind in [io::ErrorKind::NotFound, io::ErrorKind::PermissionDenied] {
            let logs = Scratch::new("tester").unwrap();
            let err = grade(&logs, &task, "def tests(check): check(1)", |_, _| {
                Err(kind.into())
            })
            .unwrap_err();
            assert!(err.to_string().contains("tester harness requires"), "{err}");
        }
    }

    #[test]
    fn a_wrong_answer_that_passes_fails_the_suite() {
        let suite = json!({"role":"tester","tasks":[{"id":"greet","language":"python",
            "task":"Greet.","correct":"base","defects":[{"solution.py":"first"}],
            "answer":"def tests(check): check(1)","wrong":"def tests(check): check(2)"}]});
        let logs = Scratch::new("tester").unwrap();
        let report = super::super::verify(&suite, &logs, |_, dir| {
            let passes = bounded(&dir.join("solution.py"))? == "base";
            let said = if passes {
                "ok\ndone\n"
            } else {
                "FAILED\ndone\n"
            };
            fs::write(dir.join("stdout"), said)?;
            fs::write(dir.join(GRADER_EXIT), if passes { "0" } else { "1" })?;
            Ok(passes)
        })
        .unwrap();
        assert_eq!(report["tasks"][0]["caught"], true);
        assert_eq!(report["tasks"][0]["wrong"], true);
        assert_eq!(report["ok"], false);
    }

    #[test]
    fn result_parser_rejects_zero_tests_and_accepts_all_failed_mutant() {
        assert_eq!(results("test result: ok. 0 passed; 0 failed;", true), None);
        assert_eq!(
            results("test result: FAILED. 0 passed; 0 failed;", false),
            None
        );
        let output = "test alpha ... FAILED\ntest beta ... FAILED\n\nfailures:\n\ntest result: FAILED. 0 passed; 2 failed; 0 ignored;";
        let parsed = results(output, false).unwrap();
        assert_eq!(parsed, [("alpha", false), ("beta", false)]);
        assert_eq!(results(output, true), None);
    }
}
