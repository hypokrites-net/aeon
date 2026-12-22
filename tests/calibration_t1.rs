use serde_json::Value;
use std::collections::HashSet;

fn suite(name: &str) -> Value {
    let data = std::fs::read(format!("bench/calibration-{name}.json")).unwrap();
    serde_json::from_slice(&data).unwrap()
}

fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| panic!("missing or blank {field}"))
}

#[test]
fn calibration_ids_are_unique() {
    let mut ids = HashSet::new();
    for name in ["t1", "t2", "t3-py"] {
        for task in suite(name)["tasks"].as_array().expect("tasks") {
            let id = text(&task["id"], "id");
            assert!(ids.insert(id.to_owned()), "duplicate id {id} in {name}");
        }
    }
}

#[test]
fn t1_composition() {
    let data = suite("t1");
    assert_eq!(data["suite"], "calibration-t1");
    assert_eq!(data["version"], 1);
    let tasks = data["tasks"].as_array().expect("tasks");
    let n = tasks.len();
    assert!(n >= 20, "only {n} tasks");
    let mut preferred = 0;
    let mut python = 0;
    for task in tasks {
        match text(&task["language"], "language") {
            "rust" | "shell" => preferred += 1,
            "python" => python += 1,
            _ => {}
        }
    }
    assert!(
        preferred * 10 >= n * 7,
        "only {preferred}/{n} Rust or shell"
    );
    assert!(python * 5 <= n, "{python}/{n} Python");
}

#[test]
fn t1_task_contract() {
    for task in suite("t1")["tasks"].as_array().expect("tasks") {
        let id = text(&task["id"], "id");
        let prompt = text(&task["task"], "task");
        let snapshot = text(&task["snapshot"], "snapshot");
        // The harness writes the snapshot as solution.rs beside the extra modules.
        let files = task["files"].as_object().expect("files");
        let count = 1 + files.len();
        assert!((3..=5).contains(&count), "{id}: {count} source files");
        for source in files.values() {
            text(source, "file content");
        }
        let answers = task["answer_files"].as_object().expect("answer_files");
        assert!(!answers.is_empty(), "{id}: empty answer_files");
        let answer = text(&task["answer"], "answer");
        let mut changed = false;
        let mut check_answer = |name: &str, before: &str, code: &str| {
            changed |= before != code;
            assert!(!prompt.contains(code), "{id}: {name} answer in task");
            // Also catch a pasted fix without the surrounding unchanged module.
            for line in code.lines().map(str::trim) {
                if line.contains(char::is_alphanumeric)
                    && !before.lines().any(|old| old.trim() == line)
                {
                    assert!(!prompt.contains(line), "{id}: leaked fix from {name}");
                }
            }
        };
        check_answer("solution", snapshot, answer);
        for (name, source) in answers {
            check_answer(
                name,
                text(&files[name], "original file"),
                text(source, "answer file"),
            );
        }
        assert!(changed, "{id}: answer identical to snapshot");
        let example = text(&task["example"], "example");
        assert_eq!(example.lines().count(), 1, "{id}: multiple examples");
        if task["language"] == "rust" {
            assert_eq!(
                ["assert!", "assert_eq!", "assert_ne!"]
                    .iter()
                    .map(|kind| example.matches(kind).count())
                    .sum::<usize>(),
                1,
                "{id}: expected one assertion"
            );
        }
        let checks = task["checks"].as_array().expect("checks");
        assert!(!checks.is_empty(), "{id}: empty checks");
        for check in checks {
            assert_ne!(text(check, "check"), example, "{id}: visible check");
        }
    }
}
