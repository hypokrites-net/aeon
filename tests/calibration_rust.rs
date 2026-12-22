use serde_json::Value;

fn suite() -> Value {
    let data = std::fs::read("bench/calibration-rust.json").unwrap();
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
fn rust_composition() {
    let data = suite();
    assert_eq!(data["suite"], "calibration-rust");
    assert_eq!(data["version"], 3);
    let tasks = data["tasks"].as_array().expect("tasks");
    assert_eq!(tasks.len(), 20);
    let mut fixes = 0;
    let mut features = 0;
    for task in tasks {
        let id = text(&task["id"], "id");
        assert_eq!(task["language"], "rust", "{id}");
        assert_eq!(task["size"], "small", "{id}");
        assert_eq!(task["file"], "solution", "{id}");
        match text(&task["skill"], "skill") {
            "fix" => fixes += 1,
            "feature" => features += 1,
            skill => panic!("{id}: unexpected skill {skill}"),
        }
    }
    assert_eq!((fixes, features), (16, 4));
}

#[test]
fn rust_task_contract() {
    for task in suite()["tasks"].as_array().expect("tasks") {
        let id = text(&task["id"], "id");
        let prompt = text(&task["task"], "task");
        let snapshot = text(&task["snapshot"], "snapshot");
        let answer = text(&task["answer"], "answer");
        assert_ne!(snapshot, answer, "{id}: unchanged answer");
        assert!(!prompt.contains(answer), "{id}: answer in task");
        let example = text(&task["example"], "example");
        assert_eq!(example.lines().count(), 1, "{id}: multiple examples");
        let checks = task["checks"].as_array().expect("checks");
        assert!(!checks.is_empty(), "{id}: empty checks");
        for check in checks {
            assert_ne!(text(check, "check"), example, "{id}: visible check");
        }
    }
}
