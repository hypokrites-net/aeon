// SPDX-License-Identifier: BSD-3-Clause
use super::Lines;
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

pub(super) fn oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn status(raw: &[u8]) -> io::Result<(String, Option<String>, bool)> {
    let mut rows = fields(raw)?;
    let mut head = None;
    let mut branch = None;
    let mut untracked = false;
    while let Some(row) = rows.next() {
        if let Some(value) = row.strip_prefix(b"# branch.oid ") {
            let value = std::str::from_utf8(value).map_err(|_| InvalidData)?;
            head = Some(match value {
                "(initial)" => None,
                s if oid(s) => Some(s.to_owned()),
                _ => return Err(InvalidData.into()),
            });
        } else if let Some(name) = row.strip_prefix(b"# branch.head ") {
            if name.is_empty() {
                return Err(InvalidData.into());
            }
            branch = Some(
                std::str::from_utf8(name)
                    .map_err(|_| InvalidData)?
                    .to_owned(),
            );
        } else if row.starts_with(b"? ") {
            untracked = true
        } else if row.starts_with(b"2 ") {
            rows.next().filter(|p| !p.is_empty()).ok_or(InvalidData)?;
        } else if !row.is_empty() && !matches!(row.first(), Some(b'#' | b'1' | b'!')) {
            return Err(InvalidData.into());
        }
    }
    Ok((
        branch.ok_or(InvalidData)?,
        head.ok_or(InvalidData)?,
        untracked,
    ))
}

fn classify(path: &[u8], planning: bool) -> Option<bool> {
    let path = String::from_utf8_lossy(path).replace('\\', "/");
    if planning
        && ["logs/", "ledger/", "brief/"]
            .iter()
            .any(|s| path.starts_with(s))
    {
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

fn file<'a>(
    row: &[u8],
    rows: &mut impl Iterator<Item = &'a [u8]>,
    planning: bool,
) -> io::Result<Lines> {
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
    Ok(match classify(path, planning) {
        None => Lines::default(),
        Some(test) => Lines {
            added,
            removed,
            tests_added: if test { added } else { 0 },
        },
    })
}

pub(super) fn live(raw: &[u8], planning: bool) -> io::Result<Lines> {
    let mut rows = fields(raw)?;
    let mut lines = Lines::default();
    while let Some(row) = rows.next() {
        if !row.is_empty() {
            lines.include(file(row, &mut rows, planning)?);
        }
    }
    Ok(lines)
}

pub(super) struct Commit {
    pub id: String,
    pub time: u64,
    pub agent: String,
    pub defaulted: bool,
    pub conflict: bool,
    pub lines: Lines,
}

// -z terminates the body and each path. Only a record boundary can
// introduce a header, even when a rename destination begins with '@'.
pub(super) fn history(raw: &[u8], planning: bool) -> io::Result<Vec<Commit>> {
    let mut rows = fields(raw)?.peekable();
    let mut seen = BTreeSet::new();
    let mut commits = Vec::new();
    while let Some(header) = rows.next() {
        if header.is_empty() {
            continue;
        }
        let header = std::str::from_utf8(header).map_err(|_| InvalidData)?;
        let (id, time) = header
            .strip_prefix('@')
            .and_then(|s| s.split_once(' '))
            .ok_or(InvalidData)?;
        if !oid(id) {
            return Err(InvalidData.into());
        }
        let time = number(time.as_bytes(), 12)?;
        let body = String::from_utf8_lossy(rows.next().ok_or(InvalidData)?);
        let mut credit = None;
        let mut conflict = false;
        for line in body.lines() {
            if let Some((key, value)) = line.split_once(':')
                && key.eq_ignore_ascii_case("Coded-By")
                && let Some(name) = crate::agent_name(value.trim()).split_whitespace().next()
            {
                conflict |= credit.is_some_and(|old| old != name);
                credit = Some(name);
            }
        }
        let mut lines = Lines::default();
        while let Some(row) = rows.next_if(|r| !r.starts_with(b"@")) {
            if !row.is_empty() {
                lines.include(file(
                    row.strip_prefix(b"\n").unwrap_or(row),
                    &mut rows,
                    planning,
                )?);
            }
        }
        if seen.insert(id) {
            commits.push(Commit {
                id: id.to_owned(),
                time,
                agent: credit.unwrap_or("Claude").to_owned(),
                defaulted: credit.is_none(),
                conflict,
                lines,
            });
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
    fn classify_ignores_planning_directories_only_when_planning() {
        for path in ["logs/a.md", "ledger/x.jsonl", "brief/n.md"] {
            assert_eq!(classify(path.as_bytes(), true), None, "{path}");
            assert_eq!(classify(path.as_bytes(), false), Some(false), "{path}");
        }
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
            assert_eq!(classify(path.as_bytes(), false), None, "{path}");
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
            assert_eq!(classify(path.as_bytes(), false), Some(true), "{path}");
        }
    }

    #[test]
    fn classify_does_not_mark_non_test_files() {
        for path in ["test_", "src/main.rs", "attest/x.rs"] {
            assert_eq!(classify(path.as_bytes(), false), Some(false), "{path}");
        }
    }
}
