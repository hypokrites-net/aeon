// SPDX-License-Identifier: BSD-3-Clause
//! Whose the landed commits are and which of their lines count.
use aeon::git::*;
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// Repositories that all have this log; `linked` is a second tree of `tree`.
struct Log(String);
impl Git for Log {
    fn common(&self, tree: &Path) -> io::Result<PathBuf> {
        match tree.to_str().unwrap() {
            "unsafe" => Err(io::ErrorKind::PermissionDenied.into()),
            "linked" => Ok("tree".into()),
            name => Ok(name.into()),
        }
    }
    fn landed(&self, _: &Path, since: u64) -> io::Result<Vec<u8>> {
        assert_eq!(since, 0);
        Ok(self.0.clone().into_bytes())
    }
}

/// The lines per agent that landed on 1 January 1970.
fn read(log: &str, trees: &[&str]) -> io::Result<BTreeMap<String, Lines>> {
    let authors = [("Me@Example.com", "claude"), ("bot@example.com", "Robot")];
    let config = serde_json::json!({"authors": BTreeMap::from(authors)});
    let trees = trees.iter().map(PathBuf::from).collect();
    let day = Default::default();
    let day = chrono::DateTime::<chrono::Utc>::date_naive(&day);
    let date = |t: chrono::DateTime<chrono::Utc>| t.date_naive();
    let mut days = Counts::daily_by(
        &Log(log.into()),
        &trees,
        &authors_of(&config),
        day,
        day,
        date,
    )?;
    Ok(days.remove(&day).unwrap().by_agent)
}

fn authors_of(config: &serde_json::Value) -> Authors {
    aeon::git::authors(config)
}

fn lines(added: u128, removed: u128, tests_added: u128) -> Lines {
    Lines {
        added,
        removed,
        tests_added,
    }
}

#[test]
fn a_commit_is_its_trailers_else_its_authors_else_nobodys() {
    let by = |email: &str, message: &str| {
        let log = format!("@{A} 100 {email}\0{message}\0\n8\t2\tx\0");
        let found = read(&log, &["tree"]).unwrap();
        found.into_keys().next()
    };
    let is = |name: &str| Some(name.to_owned());
    assert_eq!(
        by("me@example.com", "title\n\nCoded-By: Codex\n"),
        is("Codex")
    );
    let two = "title\n\nCoded-By: Grok\ncoded-by: deepseek\n";
    assert_eq!(
        by("far@example.org", two),
        is("DeepSeek-OR"),
        "the last one"
    );
    for name in ["Gemini-AG (Claude/GPT)", "Gemini-GPT"] {
        let message = format!("title\n\nCoded-By: {name}\n");
        assert_eq!(by("", &message), is("Gemini-GPT"));
    }
    assert_eq!(by("ME@example.com", "title"), is("Claude"));
    assert_eq!(by("bot@example.com", "title\n\nCoded-By:\n"), is("Robot"));
    assert_eq!(by("far@example.org", "title"), None);
    assert_eq!(by("", "title"), None);
}

#[test]
fn a_repository_and_a_commit_count_once_on_their_day() {
    let one = format!("@{A} 100\0a\n\nCoded-By: Grok\0\n6\t3\tfile\0");
    let later = format!("@{B} 86400\0b\n\nCoded-By: Grok\0\n50\t0\tfile\0");
    let log = format!("{one}{one}{later}");
    let grok = |trees: &[&str]| read(&log, trees).unwrap()["Grok"];
    assert_eq!(grok(&["tree", "linked"]), lines(6, 3, 0));
    assert_eq!(grok(&["tree", "other"]), lines(12, 6, 0));
    assert!(read(&log, &["tree", "unsafe"]).is_err());
}

#[test]
fn source_and_test_paths() {
    let mut log = format!("@{B} 250\0title\n\nCoded-By: Claude\0\n");
    for path in [
        "logs/a",
        "brief/a",
        "ledger/a",
        "Cargo.lock",
        "VENDOR/a",
        "a/third-party/x",
        "a/extern/x",
        "GO.SUM",
        "pnpm-lock.yaml",
        "bun.lockb",
        "a.log",
        "package-lock.json",
    ] {
        log.push_str(&format!("50\t0\t{path}\0"));
    }
    log.push_str(
        "1\t0\ttest_a.py\x002\t0\ta_test.c\x003\t0\ta.test.ts\x004\t0\ttest/a\x005\t1\tTests/x\0",
    );
    // A renamed file counts by its new name, a binary one has no lines.
    log.push_str("4\t1\t\0vendor/old\0tests/a\tb\nc\0-\t-\timage\0");
    assert_eq!(read(&log, &["tree"]).unwrap()["Claude"], lines(19, 2, 14));
}

#[test]
fn a_log_that_was_cut_off_is_an_error() {
    let whole = format!("@{B} 220\0body\0\n1\t1\t\0old\0new\0");
    assert!(read(&whole, &["tree"]).is_ok());
    for part in [
        &whole[..whole.len() - 4],
        &whole[..whole.len() - 1],
        "bad\0",
    ] {
        assert!(read(part, &["tree"]).is_err(), "{part:?}");
    }
}
