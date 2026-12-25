use aeon::bench::{CALIBRATION_SUITES, VERIFIED_SUITES, suite, suite_hash};
use std::collections::BTreeSet;

// Compare code, ignoring hunk coordinates, names, constants and spacing.
// Overlapping windows also catch copies with a few local edits.
fn code_shape(diff: &str) -> Vec<u8> {
    let mut shape = Vec::new();
    for line in diff.lines() {
        if line.starts_with("--- ") || line.starts_with("+++ ") || line.starts_with("@@ ") {
            continue;
        }
        let mut word = false;
        for c in line.bytes() {
            if c.is_ascii_alphanumeric() || c == b'_' {
                if !word {
                    shape.push(b'x');
                }
                word = true;
            } else {
                word = false;
                if !c.is_ascii_whitespace() {
                    shape.push(c);
                }
            }
        }
    }
    shape
}

fn review_shape(diff: &str) -> BTreeSet<[u8; 8]> {
    code_shape(diff).array_windows().copied().collect()
}

// Count repeated operations, too. A set alone loses the difference
// between a single method call and a sequence of several calls.
fn tester_shape(source: &str) -> BTreeSet<([u8; 8], usize)> {
    let mut counts = std::collections::BTreeMap::new();
    code_shape(source)
        .array_windows()
        .map(|window| {
            let n = counts.entry(*window).or_insert(0);
            *n += 1;
            (*window, *n)
        })
        .collect()
}

fn similar<T: Ord>(a: &BTreeSet<T>, b: &BTreeSet<T>) -> bool {
    // At least 80% Dice similarity between the sets of windows.
    5 * a.intersection(b).count() >= 2 * (a.len() + b.len())
}

#[test]
fn reviewer_detects_renamed_copies() {
    let a = review_shape("+++ b/a.py\n@@ -1,1 +1,1 @@\n+return sum(weights[:n]) * 10");
    let b = review_shape("+++ b/b.py\n@@ -93,1 +93,1 @@\n+return sum(prices[:count])*25");
    assert!(similar(&a, &b));
}

// Compare the work presented to the agent, excluding ids, file names,
// answers and the shared prompt. Catch both copied prose and reskinned
// markup (same syntax with the words and numbers changed).
fn docs_input(task: &serde_json::Value) -> String {
    let mut parts = vec![task["task"].as_str().unwrap()];
    parts.extend(task["page"].as_str());
    parts.extend(
        task["checklist"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|v| v.as_str().unwrap()),
    );
    let mut sources: Vec<_> = task["sources"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.values())
        .map(|v| v.as_str().unwrap())
        .collect();
    sources.sort_unstable();
    parts.extend(sources);
    parts.join("\n").to_ascii_lowercase()
}

struct DocsShape {
    prose: BTreeSet<[String; 3]>,
    markup: BTreeSet<[u8; 8]>,
}

impl DocsShape {
    fn new(text: &str) -> Self {
        let tokens: Vec<_> = text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(|w| {
                if w.chars().all(char::is_numeric) {
                    "#".to_owned()
                } else {
                    w.to_owned()
                }
            })
            .collect();
        Self {
            prose: tokens.array_windows().cloned().collect(),
            markup: review_shape(text),
        }
    }

    fn resembles(&self, other: &Self) -> bool {
        similar(&self.prose, &other.prose) || similar(&self.markup, &other.markup)
    }
}

#[test]
fn docs_reject_cosmetic_variants() {
    let docs_similar = |a, b| DocsShape::new(a).resembles(&DocsShape::new(b));
    assert!(docs_similar(
        "Check the card.\n<h2>Bus 20</h2><a href='bus'>Board</a>",
        "Check the tile.\n<h2>Train 8</h2><a href='rail'>Enter</a>"
    ));
    assert!(docs_similar(
        "Sort all five rows by date from the most recent day first.",
        "Sort all five rows by date from the most recent day first!"
    ));
}

#[test]
fn docs_suite_distribution_and_distinct_work() {
    let suite = suite("role-docs").unwrap();
    assert_eq!(suite["version"], 2);
    let mut ids = BTreeSet::new();
    let mut shapes = Vec::new();
    let mut sizes = [0; 3];
    let (mut clean, mut writes, mut repairs) = (0, 0, 0);
    for task in suite["tasks"].as_array().unwrap() {
        let id = task["id"].as_str().unwrap();
        assert!(!id.is_empty() && ids.insert(id), "{id}");
        assert_eq!(task["role"], "ui-docs");
        let shape = DocsShape::new(&docs_input(task));
        for (other, prior) in &shapes {
            assert!(!shape.resembles(prior), "{id} resembles {other}");
        }
        shapes.push((id, shape));
        let mut files = BTreeSet::new();
        files.extend(task["file"].as_str());
        if let Some(inputs) = task["sources"].as_object() {
            files.extend(inputs.keys().map(String::as_str));
        }
        match task["skill"].as_str().unwrap() {
            "review" => clean += usize::from(task["defects"].as_array().unwrap().is_empty()),
            skill @ ("write" | "repair") => {
                let outputs = task["outputs"].as_array().unwrap();
                assert!(!outputs.is_empty());
                for name in outputs {
                    let name = name.as_str().unwrap();
                    assert_eq!(files.contains(name), skill == "repair", "{id}");
                    files.insert(name);
                }
                if skill == "write" {
                    writes += 1
                } else {
                    repairs += 1
                }
            }
            _ => panic!("unknown skill for {id}"),
        }
        match task["size"].as_str().unwrap() {
            "small" => sizes[0] += 1,
            "medium" => sizes[1] += 1,
            "large" => {
                assert!(files.len() >= 3, "{id}");
                sizes[2] += 1;
            }
            _ => panic!("bad size for {id}"),
        }
    }
    assert_eq!(sizes, [40, 40, 20]);
    assert_eq!((clean, writes, repairs), (10, 20, 20));
}

#[test]
fn reviewer_suite_coverage_and_distinct_changes() {
    let suite = suite("role-reviewer").unwrap();
    assert_eq!(suite["version"], 2);
    let tasks = suite["tasks"].as_array().unwrap();
    let mut ids = BTreeSet::new();
    let mut languages = BTreeSet::new();
    let mut kinds = BTreeSet::new();
    let mut shapes = Vec::new();
    let mut counts = [0; 5];
    let mut sizes = [0; 3];
    for task in tasks {
        let id = task["id"].as_str().unwrap();
        assert!(!id.is_empty() && ids.insert(id), "{id}");
        assert_eq!(task["role"], "reviewer");
        languages.insert(task["language"].as_str().unwrap());
        let diff = task["diff"].as_str().unwrap();
        let shape = review_shape(diff);
        assert!(!shape.is_empty(), "{id}");
        for (other, prior) in &shapes {
            assert!(!similar(&shape, prior), "{id} resembles {other}");
        }
        shapes.push((id, shape));
        match task["size"].as_str().unwrap() {
            "small" => sizes[0] += 1,
            "medium" => sizes[1] += 1,
            "large" => {
                assert!(
                    diff.matches("+++ b/").count() >= 3 || diff.lines().count() >= 300,
                    "{id}"
                );
                sizes[2] += 1;
            }
            _ => panic!("bad size for {id}"),
        }
        let defects = task["defects"].as_array().unwrap();
        counts[defects.len()] += 1;
        for defect in defects {
            kinds.insert(defect["kind"].as_str().unwrap());
        }
    }
    assert_eq!(sizes, [40, 40, 20]);
    assert_eq!(counts[0], 10);
    assert!(counts.into_iter().all(|n| n > 0));
    assert_eq!(
        languages,
        BTreeSet::from(["c", "go", "js", "python", "rust", "shell"])
    );
    assert_eq!(
        kinds,
        BTreeSet::from([
            "logic",
            "bounds",
            "security",
            "error_handling",
            "concurrency",
            "resource_leak",
            "tests"
        ])
    );
}

#[test]
fn tester_rejects_renamed_implementations() {
    let a = tester_shape("def tax(items):\n    return sum(x * 3 for x in items) + 4");
    let b = tester_shape("def volume(boxes): return sum(n*500 for n in boxes)+11");
    assert!(similar(&a, &b));
}

#[test]
fn tester_suite_coverage_and_distinct_implementations() {
    let suite = suite("role-tester").unwrap();
    assert_eq!(suite["version"], 2);
    let mut ids = BTreeSet::new();
    let mut languages = BTreeSet::new();
    let mut sizes = [0; 3];
    let mut controls = 0;
    let mut shapes = Vec::new();
    for task in suite["tasks"].as_array().unwrap() {
        let id = task["id"].as_str().unwrap();
        assert!(!id.is_empty() && ids.insert(id), "{id}");
        assert_eq!(task["role"], "tester");
        languages.insert(task["language"].as_str().unwrap());
        let mut source = task["correct"].as_str().unwrap().to_owned();
        let files = aeon::bench::extra_files(task);
        for (_, body) in &files {
            source.push_str(body);
        }
        let shape = tester_shape(&source);
        let words = DocsShape::new(&task["task"].as_str().unwrap().to_lowercase()).prose;
        assert!(!shape.is_empty(), "{id}");
        for (other, prior, prose) in &shapes {
            assert!(!similar(&shape, prior), "{id} resembles {other}");
            assert!(!similar(&words, prose), "{id} repeats {other}'s contract");
        }
        shapes.push((id, shape, words));
        let size = match task["size"].as_str().unwrap() {
            "small" => 0,
            "medium" => 1,
            "large" => {
                assert!(files.len() >= 2 || source.lines().count() >= 300, "{id}");
                2
            }
            _ => panic!("bad size for {id}"),
        };
        sizes[size] += 1;
        let defects = task["defects"].as_array().map_or(0, Vec::len)
            + usize::from(task["defect"].is_string());
        if defects == 0 {
            controls += 1;
            assert!(
                task["refactors"].as_array().is_some_and(|v| !v.is_empty()),
                "{id}"
            );
        } else {
            assert!(size == 0 || defects >= 2, "{id}");
        }
        let prompt =
            aeon::bench::attempt_prompt(task, "", None, std::path::Path::new(".")).unwrap();
        for (_, body) in files {
            assert!(prompt.contains(&body), "{id}");
        }
        for key in ["answer", "wrong"] {
            let code = task[key].as_str().unwrap();
            assert!(!code.trim().is_empty() && !prompt.contains(code), "{id}");
        }
    }
    assert_eq!(sizes, [40, 40, 20]);
    assert_eq!(controls, 10);
    assert_eq!(languages, BTreeSet::from(["rust", "python", "shell", "js"]));
}

#[test]
fn bench_files_and_calibration_suites_are_loadable() {
    for &name in CALIBRATION_SUITES {
        assert!(
            suite(name).is_some(),
            "cannot load CALIBRATION_SUITES entry {name}"
        );
    }

    for entry in std::fs::read_dir("bench").unwrap() {
        let entry = entry.unwrap();
        let file = entry.file_name();
        let file = file.to_str().expect("non-UTF-8 filename in bench");
        let Some(name) = file.strip_suffix(".json") else {
            continue;
        };
        // schedule.json is the bench schedule (configuration), not a suite.
        if name == "schedule" {
            continue;
        }
        if entry.file_type().unwrap().is_file() {
            assert!(suite(name).is_some(), "cannot load bench/{file} by name");
        }
    }
}

#[test]
fn unknown_name_and_schedule_are_not_suites() {
    assert!(suite("unknown-suite").is_none());
    assert!(suite("schedule").is_none());
}

#[test]
fn scheduled_suite_resolves() {
    let data = std::fs::read("bench/schedule.json").expect("cannot read bench/schedule.json");
    let schedule: serde_json::Value =
        serde_json::from_slice(&data).expect("invalid JSON in bench/schedule.json");
    let name = schedule["suite"]
        .as_str()
        .expect("bench/schedule.json must specify a string suite");
    assert!(suite(name).is_some(), "cannot load scheduled suite {name}");
}

#[test]
fn calibration_variants_are_recorded() {
    for entry in std::fs::read_dir("bench").unwrap() {
        let entry = entry.unwrap();
        let file = entry.file_name();
        let file = file.to_str().expect("non-UTF-8 filename in bench");
        // The unverified base calibration.json has no hyphen.
        let Some(name) = file.strip_suffix(".json") else {
            continue;
        };
        // schedule.json is the bench schedule (configuration), not a suite.
        if name == "schedule" {
            continue;
        }
        if name.starts_with("calibration-") && entry.path().is_file() {
            assert!(
                VERIFIED_SUITES.iter().any(|&(suite, _)| suite == name),
                "bench/{file} is missing from VERIFIED_SUITES"
            );
        }
    }
}

#[test]
fn verified_suite_names_resolve() {
    for &(name, _) in VERIFIED_SUITES {
        assert!(
            suite(name).is_some(),
            "cannot load VERIFIED_SUITES entry {name}"
        );
    }
}

#[test]
fn verified_suites_match_recorded_hashes() {
    for &(name, recorded) in VERIFIED_SUITES {
        let path = format!("bench/{name}.json");
        let data = std::fs::read(&path).unwrap_or_else(|err| panic!("{path}: {err}"));
        let suite = serde_json::from_slice(&data).unwrap_or_else(|err| panic!("{path}: {err}"));
        assert_eq!(
            suite_hash(&suite),
            recorded,
            "{path} changed; rerun `aeon bench verify` before updating VERIFIED_SUITES"
        );
    }
}
#[test]
fn tester_answers_and_negative_examples_use_the_offline_grader() {
    let report = aeon::bench::execute(vec![
        "verify".into(),
        "--suite".into(),
        "role-tester".into(),
    ]);
    // Not every computer that builds Aeon has Node.
    if let Err(e) = &report
        && e.to_string().starts_with("tester harness requires node ")
    {
        eprintln!("not checked: {e}");
        return;
    }
    let report = report.unwrap();
    let rows = report["tasks"].as_array().unwrap();
    let bad: Vec<_> = rows
        .iter()
        .filter(|row| row["caught"] != true || row["blank"] != false || row["wrong"] != false)
        .collect();
    assert!(bad.is_empty(), "{bad:?}");
    assert_eq!(rows.len(), 100);
    assert_eq!(report["ok"], true);
}
