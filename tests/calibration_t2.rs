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
    let suites = ["t1", "t2", "t3-py", "rust"];
    let suite_count = std::fs::read_dir("bench")
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| {
            let name = name.to_string_lossy();
            name.starts_with("calibration-") && name.ends_with(".json")
        })
        .count();
    assert_eq!(suites.len(), suite_count, "missing calibration suite");
    for name in suites {
        for task in suite(name)["tasks"].as_array().expect("tasks") {
            let id = text(&task["id"], "id");
            assert!(ids.insert(id.to_owned()), "duplicate id {id} in {name}");
        }
    }
}

#[test]
fn t2_composition() {
    let data = suite("t2");
    assert_eq!(data["suite"], "calibration-t2");
    assert_eq!(data["version"], 1);
    let tasks = data["tasks"].as_array().expect("tasks");
    let n = tasks.len();
    assert!(n >= 22, "only {n} tasks");
    let mut preferred = 0;

    for task in tasks {
        if matches!(text(&task["language"], "language"), "rust" | "shell") {
            preferred += 1;
        }
    }
    assert!(preferred * 2 > n, "only {preferred}/{n} Rust or shell");
}

#[test]
fn t2_task_contract() {
    for task in suite("t2")["tasks"].as_array().expect("tasks") {
        let id = text(&task["id"], "id");
        let prompt = text(&task["task"], "task");
        let snapshot = text(&task["snapshot"], "snapshot");
        // T2 has one source file. The harness stores it in snapshot and answer.
        let files = task["files"].as_object().expect("files");
        assert_eq!(1 + files.len(), 1, "{id}: expected one source file");
        let answers = task["answer_files"].as_object().expect("answer_files");
        assert!(answers.is_empty(), "{id}: unexpected extra answer file");
        let answer = text(&task["answer"], "answer");
        assert_ne!(snapshot, answer, "{id}: unchanged answer");
        assert!(!prompt.contains(answer), "{id}: answer in task");
        // A pasted fix may omit the unchanged parts of the module.
        for line in answer.lines().map(str::trim) {
            if line.contains(char::is_alphanumeric)
                && !snapshot.lines().any(|old| old.trim() == line)
            {
                assert!(!prompt.contains(line), "{id}: leaked fix");
            }
        }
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
        if task["language"] == "shell" {
            assert_eq!(
                example.matches("[[").count(),
                1,
                "{id}: expected one shell test"
            );
        }
        let checks = task["checks"].as_array().expect("checks");
        assert!(!checks.is_empty(), "{id}: empty checks");
        for check in checks {
            assert_ne!(text(check, "check"), example, "{id}: visible check");
        }
    }
}
