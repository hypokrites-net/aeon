// SPDX-License-Identifier: BSD-3-Clause
//! No file of this repository, by its text or its name, holds a name
//! the program had before it was Aeon. The names are put together from
//! pieces here, so this file passes its own check.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// True when `text` holds a former name in any case, also with `_` or `-`
/// after its first two letters. The short name also stands inside ordinary
/// words ("wait" with "options" joined on), so there it only counts when the
/// letter before is none that such a word has.
fn holds_former_name(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    text.match_indices("ai").any(|(at, head)| {
        let rest = &text[at + head.len()..];
        let rest = rest.strip_prefix(['_', '-']).unwrap_or(rest);
        let end = ["t", "op"].concat();
        if rest.starts_with(&format!("b{end}")) {
            return true;
        }
        rest.starts_with(&end) && !text[..at].ends_with(['w', 'r', 'b', 'g'])
    })
}

/// The tracked files; every file of the tree where git cannot tell (an
/// unpacked archive, or a worktree seen from another OS).
fn files(root: &Path) -> Vec<PathBuf> {
    let listed = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z"])
        .output();
    if let Ok(out) = listed
        && out.status.success()
        && !out.stdout.is_empty()
    {
        return String::from_utf8(out.stdout)
            .unwrap()
            .split_terminator('\0')
            .map(PathBuf::from)
            .collect();
    }
    let mut found = Vec::new();
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap();
            if name == ".git" || name == "target" {
                continue;
            }
            if path.is_dir() {
                dirs.push(path);
            } else {
                found.push(path.strip_prefix(root).unwrap().to_owned());
            }
        }
    }
    found
}

#[test]
fn no_file_holds_a_former_name() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let files = files(root);
    assert!(files.iter().any(|f| f == Path::new("Cargo.toml")));
    let mut found = Vec::new();
    for file in &files {
        if holds_former_name(&file.to_string_lossy()) {
            found.push(format!("{}: the file name", file.display()));
        }
        // A tracked file may be deleted and not yet committed.
        let Ok(bytes) = fs::read(root.join(file)) else {
            continue;
        };
        for (i, line) in String::from_utf8_lossy(&bytes).lines().enumerate() {
            if holds_former_name(line) {
                found.push(format!("{}:{}", file.display(), i + 1));
            }
        }
    }
    assert!(found.is_empty(), "former names in:\n{}", found.join("\n"));
}

/// Whether a line of a comment or of a page speaks of a task or a decision by
/// its number, which says nothing to a reader of this repository. In a page
/// one in brackets does; others are examples of what a user calls a task.
fn names_a_number(line: &str, page: bool) -> bool {
    let number = |word: &str| {
        let digits = word.strip_prefix(['T', 'D']).unwrap_or("");
        // A second try has a letter behind the number.
        let digits = digits.trim_end_matches(char::is_lowercase);
        let long = if word.starts_with('T') { 3..=4 } else { 1..=3 };
        long.contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
    };
    if page {
        let inside = line.split('(').skip(1);
        let mut inside = inside.filter_map(|s| s.split(')').next());
        return inside.any(|s| s.split(", ").all(number));
    }
    let comment = line.trim_start().strip_prefix("//");
    let mut words = comment
        .into_iter()
        .flat_map(|c| c.split(|c: char| !c.is_alphanumeric()));
    words.any(number)
}

#[test]
fn no_text_names_an_internal_number() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    let mut looked = 0;
    for file in files(root) {
        let name = file.to_string_lossy().replace('\\', "/");
        let code = name == "build.rs" || name.starts_with("src/");
        let page = [
            "README.md",
            "CHANGELOG.md",
            "DESIGN.md",
            "docs/ACTIONS.md",
            "docs/SUPERVISE.md",
            "docs/LIVE-FEED.md",
            "docs/RECOGNITION.md",
        ]
        .contains(&&*name)
            || name.starts_with("docs/manual/");
        if !code && !page {
            continue;
        }
        let Ok(text) = fs::read_to_string(root.join(&file)) else {
            continue;
        };
        looked += 1;
        let lines = text.lines().enumerate();
        let bad = lines.filter(|(_, line)| names_a_number(line, page));
        found.extend(bad.map(|(i, _)| format!("{name}:{}", i + 1)));
    }
    assert!(looked > 150, "{looked}");
    assert!(
        found.is_empty(),
        "internal numbers in:\n{}",
        found.join("\n")
    );
    let id = ["T", "1234"].concat();
    assert!(names_a_number(
        &format!("    /// Paused ({id}): no clock"),
        false
    ));
    assert!(names_a_number(&format!("// {}3: kept", "D"), false));
    assert!(names_a_number(&format!("# Feed ({id})"), true));
    assert!(names_a_number(&format!("- Fixed ({id}, {id}r)."), true));
    assert!(!names_a_number(&format!("let id = \"{id}\";"), false));
    assert!(!names_a_number(&format!("aeon pause --task {id}"), true));
}

#[test]
fn former_names_are_told_from_ordinary_words() {
    let end = ["t", "op"].concat();
    for name in [
        format!("ai{end}"),
        format!("AI{}", end.to_uppercase()),
        format!("AIb{}", end.to_uppercase()),
        format!("aib{end}.exe"),
        format!("ai_{end}"),
        format!("ai-b{end}"),
        format!("AIB{}_HOME", end.to_uppercase()),
        format!("incoming/ai{end}/src"),
        // An escaped line break before it, as in JSON.
        format!("\\nai{end}"),
        format!("x.ai{end}-bench"),
    ] {
        assert!(holds_former_name(&name), "{name}");
    }
    for word in [
        "laptop",
        "a laptop's desktop",
        concat!("wait", "Options"),
        "await_top",
        concat!("trait", "ops"),
        "AI M&C",
        "ai to pick",
        "aeon top",
    ] {
        assert!(!holds_former_name(word), "{word}");
    }
}
