// SPDX-License-Identifier: BSD-3-Clause
use super::{Authors, Lines, credit};
use std::{
    collections::BTreeSet,
    io::{self, ErrorKind::InvalidData},
};

fn fields(raw: &[u8]) -> io::Result<impl Iterator<Item = &[u8]>> {
    if !raw.is_empty() && !raw.ends_with(&[0]) {
        return Err(InvalidData.into());
    }
    Ok(raw.split(|b| *b == 0))
}

fn oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// What of a repository's own is no source, by the start of its path.
const NO_SOURCE: [&str; 4] = ["logs/", "ledger/", "brief/", "target/"];

/// Whether a file is source, by its path alone.
pub(crate) fn source(path: &str) -> bool {
    classify(path.as_bytes()).is_some()
}

/// Whether a file is a test; None for one that is no source. Which files are
/// counted depends on their path alone, never on the repository or the
/// current folder.
fn classify(path: &[u8]) -> Option<bool> {
    let path = String::from_utf8_lossy(path).replace('\\', "/");
    if NO_SOURCE.iter().any(|s| path.starts_with(s)) {
        return None;
    }
    let mut parts = path.split('/');
    let name = parts.next_back()?;
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".lock")
        || lower.ends_with(".log")
        || matches!(
            lower.as_str(),
            "package-lock.json" | "pnpm-lock.yaml" | "go.sum" | "bun.lockb"
        )
    {
        return None;
    }
    let mut test = false;
    for dir in parts {
        if matches!(
            dir.to_ascii_lowercase().as_str(),
            "vendor"
                | "vendored"
                | "third_party"
                | "third-party"
                | "thirdparty"
                | "node_modules"
                | "external"
                | "extern"
        ) {
            return None;
        }
        test |= matches!(dir, "test" | "tests");
    }
    Some(
        test || name.contains("_test.")
            || name.contains(".test.")
            || name.strip_prefix("test_").is_some_and(|s| s.contains('.')),
    )
}

fn number(raw: &[u8], limit: usize) -> io::Result<u64> {
    if raw.is_empty() || raw.len() > limit || !raw.iter().all(u8::is_ascii_digit) {
        return Err(InvalidData.into());
    }
    Ok(raw.iter().fold(0, |n, b| n * 10 + u64::from(b - b'0')))
}

fn file<'a>(row: &[u8], rows: &mut impl Iterator<Item = &'a [u8]>) -> io::Result<Lines> {
    let mut parts = row.splitn(3, |b| *b == b'\t');
    let a = parts.next().ok_or(InvalidData)?;
    let d = parts.next().ok_or(InvalidData)?;
    let mut path = parts.next().ok_or(InvalidData)?;
    if path.is_empty() {
        rows.next().filter(|p| !p.is_empty()).ok_or(InvalidData)?;
        path = rows.next().filter(|p| !p.is_empty()).ok_or(InvalidData)?;
    }
    if (a, d) == (&b"-"[..], &b"-"[..]) {
        return Ok(Lines::default());
    }
    let added = number(a, 18)? as u128;
    let removed = number(d, 18)? as u128;
    Ok(match classify(path) {
        None => Lines::default(),
        Some(test) => Lines {
            added,
            removed,
            tests_added: if test { added } else { 0 },
        },
    })
}

pub(super) struct Commit {
    pub time: u64,
    /// None: nobody's.
    pub agent: Option<String>,
    pub lines: Lines,
}

// -z terminates the body and each path. Only a record boundary can
// introduce a header, even when a rename destination begins with '@'.
pub(super) fn history(raw: &[u8], authors: &Authors) -> io::Result<Vec<Commit>> {
    let mut rows = fields(raw)?.peekable();
    let mut seen = BTreeSet::new();
    let mut commits = Vec::new();
    while let Some(header) = rows.next() {
        if header.is_empty() {
            continue;
        }
        let header = String::from_utf8_lossy(header);
        let mut words = header.strip_prefix('@').ok_or(InvalidData)?.splitn(3, ' ');
        let id = words.next().filter(|id| oid(id)).ok_or(InvalidData)?;
        let time = number(words.next().ok_or(InvalidData)?.as_bytes(), 12)?;
        let body = String::from_utf8_lossy(rows.next().ok_or(InvalidData)?);
        let (agent, _) = credit(&body, words.next().unwrap_or(""), authors);
        let mut lines = Lines::default();
        while let Some(row) = rows.next_if(|r| !r.starts_with(b"@")) {
            if !row.is_empty() {
                lines.include(file(row.strip_prefix(b"\n").unwrap_or(row), &mut rows)?);
            }
        }
        if seen.insert(id.to_owned()) {
            commits.push(Commit { time, agent, lines });
        }
    }
    Ok(commits)
}

#[cfg(test)]
mod tests {
    use super::{classify, fields, number, oid};
    use std::io::ErrorKind::InvalidData;

    #[test]
    fn fields_empty_input_is_ok() {
        assert!(fields(b"").is_ok());
    }

    #[test]
    fn fields_without_trailing_nul_is_invalid_data() {
        assert!(matches!(fields(b"a"), Err(e) if e.kind() == InvalidData));
        assert!(matches!(fields(b"a\0b"), Err(e) if e.kind() == InvalidData));
        assert!(matches!(fields(b"abc"), Err(e) if e.kind() == InvalidData));
    }

    #[test]
    fn fields_splits_on_nul_with_empty_last_field() {
        let got: Vec<&[u8]> = fields(b"a\0b\0").unwrap().collect();
        assert_eq!(got, [b"a".as_slice(), b"b".as_slice(), b"".as_slice()]);
    }

    #[test]
    fn oid_accepts_40_and_64_hex_chars_in_either_case() {
        assert!(oid(&"a".repeat(40)));
        assert!(oid(&"A".repeat(40)));
        assert!(oid(&"aB".repeat(20)));
        assert!(oid(&"f".repeat(64)));
        assert!(oid(&"F".repeat(64)));
        assert!(oid(&"fF".repeat(32)));
    }

    #[test]
    fn oid_rejects_wrong_lengths_and_non_hex_chars() {
        assert!(!oid(""));
        assert!(!oid(&"a".repeat(39)));
        assert!(!oid(&"a".repeat(41)));
        assert!(!oid(&"a".repeat(63)));
        assert!(!oid(&"a".repeat(65)));
        assert!(!oid(&"g".repeat(40)));
        assert!(!oid(&format!("{}g", "a".repeat(39))));
        assert!(!oid(&format!("{}g", "a".repeat(63))));
    }

    #[test]
    fn number_parses_decimal_values() {
        assert_eq!(number(b"0", 18).unwrap(), 0);
        assert_eq!(number(b"123", 18).unwrap(), 123);
    }

    #[test]
    fn number_rejects_empty_sign_and_space() {
        assert_eq!(number(b"", 18).expect_err("must fail").kind(), InvalidData);
        assert_eq!(
            number(b"-1", 18).expect_err("must fail").kind(),
            InvalidData
        );
        assert_eq!(
            number(b"+1", 18).expect_err("must fail").kind(),
            InvalidData
        );
        assert_eq!(
            number(b" 1", 18).expect_err("must fail").kind(),
            InvalidData
        );
        assert_eq!(
            number(b"1 ", 18).expect_err("must fail").kind(),
            InvalidData
        );
        assert_eq!(number(b" ", 18).expect_err("must fail").kind(), InvalidData);
    }

    #[test]
    fn number_accepts_exactly_limit_digits_and_rejects_longer() {
        assert_eq!(number(b"0", 1).unwrap(), 0);
        assert_eq!(number(b"123", 3).unwrap(), 123);
        assert_eq!(
            number(b"123456789012345678", 18).unwrap(),
            123456789012345678
        );
        assert_eq!(number(b"00", 1).expect_err("must fail").kind(), InvalidData);
        assert_eq!(
            number(b"1234", 3).expect_err("must fail").kind(),
            InvalidData
        );
    }

    #[test]
    fn classify_ignores_what_is_no_source_in_every_repository() {
        for path in ["logs/a.md", "ledger/x.jsonl", "brief/n.md", "target/x.rs"] {
            assert_eq!(classify(path.as_bytes()), None, "{path}");
        }
        assert_eq!(classify(b"src/logs/a.rs"), Some(false));
    }

    #[test]
    fn classify_ignores_lock_log_and_vendor_paths() {
        for path in [
            "Cargo.lock",
            "a/b.log",
            "package-lock.json",
            "go.sum",
            "vendor/x.rs",
            "a/node_modules/b.js",
            "third-party/c.c",
        ] {
            assert_eq!(classify(path.as_bytes()), None, "{path}");
        }
    }

    #[test]
    fn classify_marks_test_files() {
        for path in [
            "tests/a.rs",
            "src/test/b.rs",
            "a_test.go",
            "x.test.ts",
            "test_value.py",
            "src\\tests\\a.rs",
        ] {
            assert_eq!(classify(path.as_bytes()), Some(true), "{path}");
        }
    }

    #[test]
    fn classify_does_not_mark_non_test_files() {
        for path in ["test_", "src/main.rs", "attest/x.rs"] {
            assert_eq!(classify(path.as_bytes()), Some(false), "{path}");
        }
    }
}
