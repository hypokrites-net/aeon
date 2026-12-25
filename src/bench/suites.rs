// SPDX-License-Identifier: BSD-3-Clause
//! The built-in task suites and the prompts their tasks become.
use super::*;

/// A suite's content hash (FNV-1a 64 of its JSON text), for recording which
/// suite a result came from and which suites were verified.
pub fn suite_hash(suite: &Value) -> String {
    format!("{:016x}", fnv1a(crate::canonical::text(suite).as_bytes()))
}

/// FNV-1a, 64 bit.
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// A shipped core, role or calibration suite by name.
pub fn suite(name: &str) -> Option<Value> {
    let text = match name {
        "core" => include_str!("../../bench/core.json"),
        "role-reviewer" => include_str!("../../bench/role-reviewer.json"),
        "role-tester" => include_str!("../../bench/role-tester.json"),
        "role-docs" => include_str!("../../bench/role-docs.json"),
        "calibration" => include_str!("../../bench/calibration.json"),
        "calibration-rust" => include_str!("../../bench/calibration-rust.json"),
        "calibration-t3-py" => include_str!("../../bench/calibration-t3-py.json"),
        "calibration-t2" => include_str!("../../bench/calibration-t2.json"),
        "calibration-t1" => include_str!("../../bench/calibration-t1.json"),
        _ => return None,
    };
    serde_json::from_str(text).ok()
}

/// The suites `aeon tune` calibrates on: the T3 set.
pub const CALIBRATION_SUITES: &[&str] = &["calibration-rust", "calibration-t3-py"];

/// Each tier's own calibration set (an agent is placed at a tier only on
/// that tier's set). T3: small one-function tasks, 80% Rust. T2: one-file
/// tasks in a 150-300 line Rust module, plus shell/CLI tasks. T1: small
/// crates of 3-5 files.
pub fn tier_suites(tier: crate::prompt::tiers::Tier) -> &'static [&'static str] {
    use crate::prompt::tiers::Tier;
    match tier {
        Tier::T3 => CALIBRATION_SUITES,
        Tier::T2 => &["calibration-t2"],
        Tier::T1 => &["calibration-t1"],
    }
}

/// Suites checked with `aeon bench verify` (every snapshot fails its
/// checks and example, every answer passes both), by content hash. A
/// calibration suite not listed here at its current hash is refused.
pub const VERIFIED_SUITES: &[(&str, &str)] = &[
    ("role-reviewer", "96e0791d9712417f"),
    ("role-tester", "f8689982980337be"),
    ("role-docs", "52badfd701fa52eb"),
    ("calibration-rust", "66e543c5b8321d04"),
    ("calibration-t3-py", "dc500f54c10ec220"),
    ("calibration-t2", "9eb60e9c046b6544"),
    ("calibration-t1", "2d30b52a0d9b8b63"),
];

/// Refuse a calibration suite whose content was not verified.
pub fn check_verified(name: &str) -> io::Result<()> {
    let s = suite(name).ok_or_else(invalid)?;
    let hash = suite_hash(&s);
    if VERIFIED_SUITES.contains(&(name, hash.as_str())) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "suite {name} at hash {hash} has no recorded `aeon bench verify`; verify it and record the hash in VERIFIED_SUITES"
            ),
        ))
    }
}

/// A task's brief: what the compiler's templates are filled from.
pub fn brief(task: &Value, file: &str) -> Option<String> {
    let names: Vec<String> = extra_files(task).into_iter().map(|(n, _)| n).collect();
    let edit = if names.is_empty() {
        format!("Edit only {file}.")
    } else {
        format!(
            "The crate is {file} with its modules {}; edit only these files and add none.",
            names.join(", ")
        )
    };
    Some(format!(
        "{} {edit} Use the standard library only. Leave the interface unchanged.",
        task["task"].as_str()?
    ))
}

/// The visible test a task's `example` becomes (name, contents), if any.
pub fn example_test(task: &Value) -> Option<(&'static str, String)> {
    let ex = task["example"].as_str()?;
    match task["language"].as_str()? {
        "python" => Some((
            "test_solution.py",
            format!("{}{ex}\n", python_import(task).ok()?),
        )),
        "shell" => Some((
            "test_solution.sh",
            format!("source ./solution.sh || exit 1\n{ex}\n"),
        )),
        "rust" => Some((
            "test_solution.rs",
            format!("include!(\"solution.rs\");\nfn main() {{\n    {ex}\n}}\n"),
        )),
        _ => None,
    }
}

/// The attempt prompt, compiled by the prompt compiler with the real
/// template (`template`, else T1-v1) from the files in `work` (the snapshot
/// and, if the task has one, its visible test). Hidden checks and the answer
/// are never read.
pub fn attempt_prompt(
    task: &Value,
    file: &str,
    template: Option<&str>,
    work: &Path,
) -> io::Result<String> {
    use crate::prompt::{compile, tags, tiers::Tier};
    match role(task)? {
        role if reviewer::supports(role) => return reviewer::prompt(role, task),
        "tester" => return tester::prompt(task),
        _ => {}
    }
    let tier = template
        .and_then(crate::prompt::ab::tier_of_id)
        .unwrap_or(Tier::T1);
    let brief = brief(task, file).ok_or_else(invalid)?;
    let mut files = vec![file.to_owned()];
    files.extend(extra_files(task).into_iter().map(|(n, _)| n));
    let row = json!({"files": files, "test": example_test(task).map(|(n, _)| n)});
    let tags = tags::Tags {
        kind: match task["skill"].as_str() {
            Some(k) if tags::KINDS.contains(&k) => k.to_owned(),
            _ => "fix".to_owned(),
        },
        scope: tags::Scope::Function,
        context: "self-contained".into(),
        checkable: "new-test".into(),
        inferred: false,
    };
    let name = task["id"].as_str().ok_or_else(invalid)?;
    let doc = compile::compile(&compile::Request {
        task: name,
        row: &row,
        brief: &brief,
        tags: &tags,
        tier,
        level: None,
        repo: Some(work),
        template: template.or(Some(DEFAULT_TEMPLATE)),
    })
    .map_err(|refusal| io::Error::other(format!("prompt compiler refused {name}: {refusal}")))?;
    doc["prompt"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(invalid)
}

// Reference code independent of the measured tasks. Only the public
// snapshots of other crates, never their examples, checks or answers.
pub(super) static REFERENCE: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    let mut context = String::from("\n\nOther modules (read only)\n");
    for name in ["calibration-t1", "calibration-t2"] {
        let s = suite(name).unwrap();
        for t in s["tasks"].as_array().unwrap() {
            let id = t["id"].as_str().unwrap();
            context.push_str(&format!(
                "\n{id}/{}\n{}\n",
                solution(t).unwrap(),
                t["snapshot"].as_str().unwrap()
            ));
            for (file, src) in extra_files(t) {
                context.push_str(&format!("\n{id}/{file}\n{src}\n"));
            }
        }
    }
    context
});

pub(crate) fn reference_hash() -> String {
    format!("{:016x}", fnv1a(REFERENCE.as_bytes()))
}

/// Only public inputs enter the prompt. Non-coders get a visible check
/// of their submission contract, never the hidden reference submission.
pub(crate) fn sweep_prompt(
    task: &Value,
    setting: crate::prompt::sweep::Setting,
    window: usize,
) -> io::Result<String> {
    let (brief, test, context) = match role(task)? {
        r if reviewer::supports(r) => (
            reviewer::prompt(r, task)?,
            reviewer::schema(task),
            String::new(),
        ),
        "tester" => (
            tester::prompt(task)?,
            test_script(tester::language(task)?.file)
                .ok_or_else(invalid)?
                .1,
            String::new(),
        ),
        _ => {
            let file = solution(task)?;
            let (name, text) = example_test(task).ok_or_else(invalid)?;
            let source = task["snapshot"].as_str().ok_or_else(invalid)?;
            (
                brief(task, file).ok_or_else(invalid)?,
                format!("{name}\n{text}"),
                format!("{file}\n{source}"),
            )
        }
    };
    let mut prompt = setting.render(&brief, Some(&test), &context, window)?;
    // Prefer code at ~3 bytes/token. Near the byte ceiling, reserve room
    // for denser context to approach the requested number of tokens.
    let code_budget = setting
        .size
        .saturating_mul(3)
        .min(window.saturating_sub(setting.size).saturating_mul(3) / 2);
    let end = REFERENCE.floor_char_boundary(
        code_budget
            .saturating_sub(prompt.len())
            .min(REFERENCE.len()),
    );
    prompt.push_str(&REFERENCE[..end]);
    // Top up with reproducible CI history. Single digits separated
    // by spaces approximate one token per byte on byte-level tokenizers.
    // All cells use the same seed, independent of grading.
    let header = "\n\nUnrelated CI history (exit codes, one build per row)\n";
    let room = window.saturating_sub(prompt.len());
    let wanted = setting.size.saturating_sub(prompt.len().div_ceil(3));
    if wanted.min(room) > header.len() {
        prompt.push_str(header);
        let mut state = 17u32;
        for i in 0..(wanted - header.len() / 3).min(room - header.len()) / 2 {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            prompt.push(if state >> 30 == 0 { '1' } else { '0' });
            prompt.push(if i % 32 == 31 { '\n' } else { ' ' });
        }
    }
    Ok(prompt)
}

/// A multi-file task's other source files (`files`: name -> snapshot),
/// written beside the solution in the same language.
pub fn extra_files(task: &Value) -> Vec<(String, String)> {
    task["files"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
        .filter(|(k, _)| is_plain_name(task, k))
        .collect()
}

pub(super) fn is_plain_name(task: &Value, k: &str) -> bool {
    !k.contains("..")
        && solution(task)
            .ok()
            .and_then(|file| file.strip_prefix("solution"))
            .and_then(|suffix| k.strip_suffix(suffix))
            .is_some_and(|stem| !stem.is_empty() && stem != "solution")
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
}
