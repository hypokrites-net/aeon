// SPDX-License-Identifier: BSD-3-Clause
//! Mutation grading for Rust test submissions.
use super::{GRADE_SEQ, GRADER_EXIT, GRADER_STDERR, Scratch, Value, bounded, invalid};
use std::{
    fs, io,
    path::Path,
    process::{Command, Stdio},
    sync::atomic::Ordering,
};

pub(super) const FILE: &str = "test_solution.rs";
pub(super) const START: &str = "mod solution;\nuse solution::*;\n";
const REPEATS: usize = 3;

pub(super) fn prompt(task: &Value) -> io::Result<String> {
    let spec = task["task"].as_str().ok_or_else(invalid)?;
    let correct = task["correct"].as_str().ok_or_else(invalid)?;
    Ok(format!(
        "Write deterministic Rust #[test] functions in {FILE} to check this contract. \
         Edit only {FILE}, which starts with `mod solution; use solution::*;`. \
         Use only the standard library and safe Rust. Test behavior only, without reading \
         source files or using external resources. Your tests must pass on the correct \
         solution.rs below and fail on a hidden defective implementation. \
         Compile with rustc --edition=2024 --test {FILE}.\n\n{spec}\n\n{correct}"
    ))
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

pub(super) fn grade(
    logs: &Path,
    task: &Value,
    code: &str,
    mut run: impl FnMut(&mut Command, &Path) -> io::Result<bool>,
) -> io::Result<bool> {
    let code = code.replace("\r\n", "\n");
    // As with coder workspace checks, this is a guard against obvious
    // shortcuts, not a sandbox. Comparing source text is not a behavior test.
    let compact: String = code.split_whitespace().collect();
    if ["include_str!", "include_bytes!", "include!"]
        .iter()
        .any(|pattern| compact.contains(pattern))
    {
        return Ok(false);
    }
    let mut names = vec![];
    for side in ["correct", "defect"] {
        let correct = side == "correct";
        let source = task[side].as_str().ok_or_else(invalid)?;
        let dir = std::env::temp_dir().join(format!(
            "aeon-tester-{}-{}",
            std::process::id(),
            GRADE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir)?;
        let _cleanup = Scratch(&dir);
        fs::write(dir.join("solution.rs"), source)?;
        fs::write(dir.join(FILE), &code)?;
        let exe = format!("verify{}", std::env::consts::EXE_SUFFIX);
        let compiled = run(
            Command::new("rustc")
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
        )?;
        if !compiled {
            if let Ok(stderr) = bounded(&dir.join(GRADER_STDERR)) {
                fs::write(logs.join(GRADER_STDERR), stderr)?;
            }
            return Ok(false);
        }
        fs::remove_file(dir.join("solution.rs"))?;
        let mut first = None;
        for i in 0..REPEATS {
            let cwd = dir.join(i.to_string());
            fs::create_dir(&cwd)?;
            let output = cwd.join("stdout");
            let success = match run(
                Command::new(dir.join(&exe))
                    .args(["--test-threads=1", "--color=never", "--format=pretty"])
                    .stdout(fs::File::create(&output)?),
                &cwd,
            ) {
                Err(e) if e.kind() == io::ErrorKind::TimedOut => return Ok(false),
                result => result?,
            };
            let exit = bounded(&cwd.join(GRADER_EXIT))?;
            let stdout = bounded(&output).unwrap_or_default();
            fs::write(logs.join(format!("{side}-{i}.stdout")), &stdout)?;
            let expected_exit = if correct { "0" } else { "101" };
            if success != correct || exit != expected_exit {
                return Ok(false);
            }
            let Some(tests) = results(&stdout, correct) else {
                return Ok(false);
            };
            if correct && i == 0 {
                names = tests.iter().map(|(name, _)| name.to_string()).collect();
            }
            if !tests
                .iter()
                .map(|(name, _)| *name)
                .eq(names.iter().map(String::as_str))
            {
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
