// SPDX-License-Identifier: BSD-3-Clause
//! Aeon reads nothing from a planning tree. No source file opens a
//! `ledger/`, `agents/`, `brief`, `next/`, `prompt-state` or `data/` path
//! relative to a root, nor reads the planning-only environment and files.
use std::fs;
use std::path::{Path, PathBuf};

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "fixtures") {
                sources(&path, out);
            }
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn all() -> Vec<(PathBuf, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    sources(&root.join("src"), &mut files);
    sources(&root.join("tests"), &mut files);
    files
        .into_iter()
        .filter(|p| p.file_name().is_some_and(|n| n != "no_planning_paths.rs"))
        .map(|p| {
            let text = fs::read_to_string(&p).unwrap();
            (p, text)
        })
        .collect()
}

fn manual_pages() -> impl Iterator<Item = PathBuf> {
    fs::read_dir("docs/manual")
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
}

// The literal a `join(` opens with, after `"` or `format!("`.
fn joined(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for (i, _) in text.match_indices(".join(") {
        let rest = &text[i + ".join(".len()..];
        let rest = rest.strip_prefix("format!(").unwrap_or(rest);
        if let Some(lit) = rest.strip_prefix('"') {
            out.push(&lit[..lit.find('"').unwrap_or(lit.len())]);
        }
    }
    out
}

fn planning_path(lit: &str) -> bool {
    let first = lit.split('/').next().unwrap_or(lit);
    matches!(first, "ledger" | "agents" | "brief" | "next" | "data") && lit != "data"
        || lit.starts_with("ledger.db")
        || lit.starts_with("prompt-state")
        || first == "market-history"
        || lit == "market-prices.json"
}

#[test]
fn no_root_join_opens_a_planning_path() {
    let mut found = Vec::new();
    for (path, text) in all() {
        for lit in joined(&text) {
            if planning_path(lit) {
                found.push(format!("{}: join(\"{lit}\")", path.display()));
            }
        }
    }
    assert!(
        found.is_empty(),
        "planning paths still joined:\n{}",
        found.join("\n")
    );
}

#[test]
fn no_planning_environment_or_files_are_read() {
    let words = [
        ["LIMINAL", "_SOURCE"].concat(),
        ["DISPATCH", "_FILES"].concat(),
        ["CLAUDE", "_PLAN_USD"].concat(),
        ["planning", "_root"].concat(),
        ["plan", "_probes"].concat(),
        ["next/", "queue"].concat(),
        ["prompt", "-state"].concat(),
    ];
    let mut found = Vec::new();
    for (path, text) in all() {
        for w in &words {
            if text.contains(w.as_str()) {
                found.push(format!("{}: {w}", path.display()));
            }
        }
    }
    assert!(
        found.is_empty(),
        "planning reads remain:\n{}",
        found.join("\n")
    );
}

/// The database is named by `store::ledger_db`; no text shipped with Aeon or
/// printed by it says the name it had in the planning tree.
#[test]
fn texts_name_the_database_file_the_code_opens() {
    let file = aeon::store::ledger_db("");
    let old = "ledger.db";
    assert_ne!(file, Path::new(old));
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut texts = all();
    for doc in [
        "docs/manual/settings.md",
        "skill/SKILL.md",
        "skill/references/commands.md",
        "skill/references/json.md",
        "skill/references/mcp.md",
    ] {
        let text = fs::read_to_string(root.join(doc)).unwrap();
        assert!(text.contains(file.to_str().unwrap()), "{doc}");
        texts.push((doc.into(), text));
    }
    for path in [PathBuf::from("README.md")]
        .into_iter()
        .chain(manual_pages())
    {
        let text = fs::read_to_string(&path).unwrap();
        texts.push((path, text));
    }
    let found: Vec<_> = texts
        .iter()
        .flat_map(|(path, text)| {
            text.lines()
                .enumerate()
                .filter(|(_, line)| line.contains(old))
                .map(move |(i, _)| format!("{}:{}", path.display(), i + 1))
        })
        .collect();
    assert!(found.is_empty(), "{old} is named in:\n{}", found.join("\n"));
}

/// No text names a file Aeon does not open or a script it does not
/// ship, whether in the code's messages and comments or in the manuals. The
/// changelog speaks of the past and is left out.
#[test]
fn texts_name_no_planning_file() {
    let files = [
        "agents/plans.md",
        "agents/off.json",
        "agents/models.json",
        "agents/capabilities.json",
        "brief/market",
        "brief/notes.md",
        "ledger/prompt-events",
        "ledger/calibration",
        "ledger/{",
    ];
    let in_manuals = [
        "ledger/*.jsonl",
        "LIMINAL_SOURCE",
        "planning root",
        "planning directory",
        "from planning",
        "value.py",
        "brief.py",
        "pacing.py",
        "ledger.py",
        "tools/dispatch",
        "tools/accept-gate",
        "tools/ledger",
        // Projects of those who wrote Aeon: an example is anyone's.
        "::Zeta",
        "Xiu",
        "AI M&C",
        "LIMINAL-NET",
        "Skillz",
        "linux-utilities",
    ];
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    let mut check = |path: &Path, text: &str, words: &[&str]| {
        for (i, line) in text.lines().enumerate() {
            for w in words.iter().filter(|w| line.contains(**w)) {
                found.push(format!("{}:{}: {w}", path.display(), i + 1));
            }
        }
    };
    for (path, text) in all() {
        check(&path, &text, &files);
    }
    for doc in [
        "README.md",
        "DESIGN.md",
        "bench/README.md",
        "docs/ACTIONS.md",
        "docs/BRIEF-EXPORT.md",
        "docs/LIVE-FEED.md",
        "docs/MARKET.md",
        "docs/PROTOCOL.md",
        "docs/RECOGNITION.md",
        "docs/SUPERVISE.md",
        "skill/SKILL.md",
        "skill/references/commands.md",
        "skill/references/json.md",
        "skill/references/mcp.md",
        "skill/references/recipes.md",
        "skill/references/rules.md",
    ]
    .into_iter()
    .map(PathBuf::from)
    .chain(manual_pages())
    {
        let text = fs::read_to_string(root.join(&doc)).unwrap();
        check(&doc, &text, &files);
        check(&doc, &text, &in_manuals);
    }
    assert!(
        found.is_empty(),
        "planning files are named in:\n{}",
        found.join("\n")
    );
}

#[test]
fn the_planning_samples_are_caught() {
    // The checks above are not vacuous: each old form is still recognised.
    for old in [
        r#"root.join("ledger")"#,
        r#"root.join("ledger.db")"#,
        r#"root.join("agents/plans.md")"#,
        r#"root.join("brief")"#,
        r#"root.join("brief/market-prices.json")"#,
        r#"root.join("next/queue")"#,
        r#"root.join("prompt-state.json")"#,
        r#"root.join("data/bench")"#,
        r#"dir.join(format!("ledger/{x}.jsonl"))"#,
    ] {
        assert!(joined(old).iter().any(|l| planning_path(l)), "{old}");
    }
    for fine in [r#"root.join("records")"#, r#"repo.join("data.bin")"#] {
        assert!(!joined(fine).iter().any(|l| planning_path(l)), "{fine}");
    }
}

#[test]
fn default_root_is_the_state_dir_never_the_working_directory() {
    let root = aeon::store::default_root();
    assert!(root.is_absolute() || root == Path::new(".aeon"), "{root:?}");
    assert_ne!(root, Path::new("."));
    for path in [
        aeon::store::ledger_dir(&root),
        aeon::store::ledger_db(&root),
        aeon::store::config(&root, "plans.md"),
        aeon::store::market_prices(&root),
        aeon::store::benchmarks(&root),
        aeon::store::bench(&root),
        aeon::store::calibration(&root),
        aeon::store::tasks(&root),
        aeon::store::reports(&root),
    ] {
        assert!(path.starts_with(&root), "{path:?}");
    }
}
