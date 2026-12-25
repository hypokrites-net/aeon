//! The calibration suites under bench/ hold what the harness expects of them.
use serde_json::Value;
use std::collections::HashSet;

const SUITES: [&str; 4] = ["t1", "t2", "t3-py", "rust"];

fn suite(name: &str) -> Value {
    let data = std::fs::read(format!("bench/calibration-{name}.json")).unwrap();
    serde_json::from_slice(&data).unwrap()
}

/// The tasks of a suite of this version.
fn tasks(name: &str, version: u64) -> Vec<Value> {
    let data = suite(name);
    assert_eq!(data["suite"], format!("calibration-{name}"));
    assert_eq!(data["version"], version);
    data["tasks"].as_array().expect("tasks").clone()
}

fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| panic!("missing or blank {field}"))
}

fn count(tasks: &[Value], languages: &[&str]) -> usize {
    let language = |t: &&Value| languages.contains(&text(&t["language"], "language"));
    tasks.iter().filter(language).count()
}

#[test]
fn calibration_ids_are_unique() {
    let names = std::fs::read_dir("bench").unwrap().map(|entry| {
        let name = entry.unwrap().file_name();
        name.to_string_lossy().into_owned()
    });
    let files = names.filter(|n| n.starts_with("calibration-") && n.ends_with(".json"));
    assert_eq!(files.count(), SUITES.len(), "missing calibration suite");
    let mut ids = HashSet::new();
    for name in SUITES {
        for task in suite(name)["tasks"].as_array().expect("tasks") {
            let id = text(&task["id"], "id");
            assert!(ids.insert(id.to_owned()), "duplicate id {id} in {name}");
        }
    }
}

#[test]
fn t1_composition() {
    let tasks = tasks("t1", 1);
    let n = tasks.len();
    assert!(n >= 20, "only {n} tasks");
    let preferred = count(&tasks, &["rust", "shell"]);
    assert!(
        preferred * 10 >= n * 7,
        "only {preferred}/{n} Rust or shell"
    );
    let python = count(&tasks, &["python"]);
    assert!(python * 5 <= n, "{python}/{n} Python");
}

#[test]
fn t2_composition() {
    let tasks = tasks("t2", 1);
    let n = tasks.len();
    assert!(n >= 22, "only {n} tasks");
    let preferred = count(&tasks, &["rust", "shell"]);
    assert!(preferred * 2 > n, "only {preferred}/{n} Rust or shell");
}

#[test]
fn t3_py_composition() {
    // The suite's note says five Python tasks beside those in Rust.
    let tasks = tasks("t3-py", 1);
    assert_eq!((tasks.len(), count(&tasks, &["python"])), (5, 5));
}

#[test]
fn rust_composition() {
    let tasks = tasks("rust", 3);
    assert_eq!((tasks.len(), count(&tasks, &["rust"])), (20, 20));
    let mut fixes = 0;
    for task in &tasks {
        let id = text(&task["id"], "id");
        assert_eq!(task["size"], "small", "{id}");
        assert_eq!(task["file"], "solution", "{id}");
        match text(&task["skill"], "skill") {
            "fix" => fixes += 1,
            "feature" => {}
            skill => panic!("{id}: unexpected skill {skill}"),
        }
    }
    assert_eq!(fixes, 16);
}

/// Whether an example is one assertion of its language.
fn one_assertion(language: &str, example: &str) -> bool {
    let found = |kinds: &[&str]| kinds.iter().map(|k| example.matches(k).count()).sum();
    let n: usize = match language {
        "rust" => found(&["assert!", "assert_eq!", "assert_ne!"]),
        "shell" => found(&["[["]),
        "python" if example.starts_with("assert ") => found(&["assert "]),
        _ => 1,
    };
    n == 1
}

/// What every task holds. Its first source file is `snapshot`, the others are
/// `files`; the answer has the same two parts.
fn contract(name: &str, sources: std::ops::RangeInclusive<usize>) {
    for task in suite(name)["tasks"].as_array().expect("tasks") {
        let id = text(&task["id"], "id");
        let prompt = text(&task["task"], "task");
        let of = |key: &str| task[key].as_object().cloned().unwrap_or_default();
        let (files, answers) = (of("files"), of("answer_files"));
        let n = 1 + files.len();
        assert!(sources.contains(&n), "{id}: {n} source files");
        assert_eq!(answers.is_empty(), files.is_empty(), "{id}: answer_files");
        for source in files.values() {
            text(source, "file content");
        }
        let mut pairs = vec![(&task["snapshot"], &task["answer"])];
        pairs.extend(answers.iter().map(|(name, after)| (&files[name], after)));
        let mut changed = false;
        for (before, after) in pairs {
            let (before, after) = (text(before, "source"), text(after, "answer"));
            changed |= before != after;
            assert!(!prompt.contains(after), "{id}: answer in task");
            // Nor a fix without the unchanged code around it; a single short
            // word such as `None` is no fix.
            for line in after.lines().map(str::trim) {
                if line.len() > 4
                    && line.contains(char::is_alphanumeric)
                    && !before.lines().any(|old| old.trim() == line)
                {
                    assert!(!prompt.contains(line), "{id}: leaked fix");
                }
            }
        }
        assert!(changed, "{id}: answer identical to snapshot");
        let example = text(&task["example"], "example");
        assert_eq!(example.lines().count(), 1, "{id}: multiple examples");
        let language = text(&task["language"], "language");
        assert!(one_assertion(language, example), "{id}: {example}");
        let checks = task["checks"].as_array().expect("checks");
        assert!(!checks.is_empty(), "{id}: empty checks");
        for check in checks {
            assert_ne!(text(check, "check"), example, "{id}: visible check");
        }
    }
}

#[test]
fn task_contracts() {
    contract("t1", 3..=5);
    contract("t2", 1..=1);
    contract("t3-py", 3..=5);
    contract("rust", 1..=1);
}
