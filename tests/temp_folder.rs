// SPDX-License-Identifier: BSD-3-Clause
//! Only `src/scratch.rs` names the system's temp folder. A test gets
//! its folder from `scratch::test_dir`, which removes it when the test ends;
//! one that asks for the temp folder itself leaves its files there for good.
use std::fs;
use std::path::{Path, PathBuf};

/// The one source that may, and the one whose files a run's agent watches.
const OWNER: &str = "src/scratch.rs";
const STOP_FILES: &str = "src/run/windows.rs";

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// The ways to the temp folder that `text`, the source `name`, takes.
fn ways(name: &str, text: &str) -> Vec<String> {
    // In two parts each: this file is a source too.
    let ways = [
        ["temp", "_dir"],
        ["GetTemp", "Path"],
        ["\"TEM", "P\""],
        ["\"TM", "P\""],
        ["\"TM", "PDIR\""],
        ["scratch::", "file"],
    ];
    ways.iter()
        .map(|parts| parts.concat())
        .filter(|way| text.contains(way.as_str()))
        .filter(|way| name != OWNER && !(name == STOP_FILES && way.starts_with("scratch")))
        .collect()
}

#[test]
fn only_the_scratch_module_names_the_temp_folder() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for dir in ["src", "tests", "examples"] {
        sources(&root.join(dir), &mut files);
    }
    let mut found = Vec::new();
    let mut names = Vec::new();
    for path in files {
        let name = path.strip_prefix(root).unwrap().to_str().unwrap();
        let name = name.replace('\\', "/");
        let text = fs::read_to_string(&path).unwrap();
        for way in ways(&name, &text) {
            found.push(format!("{name}: {way}"));
        }
        names.push(name);
    }
    for name in [OWNER, STOP_FILES, "tests/temp_folder.rs"] {
        assert!(names.iter().any(|n| n == name), "{name} was not read");
    }
    assert!(
        found.is_empty(),
        "make the folder with scratch::test_dir(\"name\"):\n{}",
        found.join("\n")
    );
}

#[test]
fn a_test_with_a_folder_of_its_own_is_found() {
    let call = ["let d = std::env::temp", "_dir().join(\"x\");"].concat();
    assert_eq!(ways("tests/a.rs", &call).len(), 1);
    assert_eq!(ways(STOP_FILES, &call).len(), 1);
    assert!(ways(OWNER, &call).is_empty());
    for variable in ["TEM_P", "TM_P", "TMP_DIR"] {
        let read = format!("env::var({:?})", variable.replace('_', ""));
        assert_eq!(ways("src/a.rs", &read).len(), 1, "{variable}");
    }
    let file = ["crate::scratch::", "file(\"x\")"].concat();
    assert_eq!(ways("src/a.rs", &file).len(), 1);
    assert!(ways(STOP_FILES, &file).is_empty());
    assert!(ways("src/a.rs", "crate::scratch::test_dir(\"x\")").is_empty());
}
