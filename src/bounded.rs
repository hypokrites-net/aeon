//! Bounded reads of state files (T1320).
//!
//! The state dir's JSON, Markdown and JSONL state is read through
//! [`read_text`]: the path must name a regular file (a directory, FIFO or
//! device is refused before anything is read), the file may hold at most the
//! caller's byte limit (a larger file is an error, never a truncated text), and
//! the bytes must be UTF-8. Every refusal is an [`io::ErrorKind::InvalidData`]
//! error naming the path, except a missing or unopenable file, which keeps its
//! own kind so callers that treat it as absent still do.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// Limit for a single state document (JSON or Markdown).
pub const STATE_MAX: u64 = 16 << 20;
/// Limit for one append-only JSONL file.
pub const JSONL_MAX: u64 = 256 << 20;

fn invalid(path: &Path, why: String) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{}: {why}", path.display()),
    )
}

/// Read `path` as UTF-8 text of at most `max` bytes, refusing anything but a
/// regular file.
pub fn read_text(path: &Path, max: u64) -> io::Result<String> {
    let file = File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(invalid(path, "not a regular file".into()));
    }
    if meta.len() > max {
        return Err(invalid(path, format!("over {max} bytes")));
    }
    // The file may grow after the size check: read one byte past the limit.
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(invalid(path, format!("over {max} bytes")));
    }
    String::from_utf8(bytes).map_err(|_| invalid(path, "not UTF-8".into()))
}

/// A fresh, empty scratch directory for a test (removed first if left over).
#[cfg(test)]
pub(crate) fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("aeon-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn exact_limit_reads_and_one_more_byte_is_refused() {
        let dir = scratch("bounded-limit");
        let path = dir.join("a.json");
        fs::write(&path, "x".repeat(10)).unwrap();
        assert_eq!(read_text(&path, 10).unwrap(), "x".repeat(10));
        let err = read_text(&path, 9).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("over 9 bytes"), "{err}");
    }

    #[test]
    fn directories_and_invalid_utf8_are_refused_and_missing_keeps_its_kind() {
        let dir = scratch("bounded-kinds");
        let err = read_text(&dir, STATE_MAX).unwrap_err();
        assert!(
            err.kind() == io::ErrorKind::InvalidData
                || err.kind() == io::ErrorKind::PermissionDenied,
            "{err:?}"
        );
        let bad = dir.join("bad");
        fs::write(&bad, [0xff, 0xfe]).unwrap();
        let err = read_text(&bad, STATE_MAX).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("not UTF-8"), "{err}");
        let gone = read_text(&dir.join("gone"), STATE_MAX).unwrap_err();
        assert_eq!(gone.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn oversize_market_prices_are_not_parsed() {
        let root = scratch("bounded-market");
        fs::create_dir_all(crate::store::market_dir(&root)).unwrap();
        let doc = r#"{"date":"2026-12-20","in":1.0,"out":2.0}"#;
        let path = crate::store::market_prices(&root);
        fs::write(&path, doc).unwrap();
        assert!(crate::ledger::cost::market(&root).is_some());
        fs::write(&path, format!("{doc}{}", " ".repeat(STATE_MAX as usize))).unwrap();
        assert!(crate::ledger::cost::market(&root).is_none());
    }

    #[test]
    fn oversize_models_json_gives_no_price() {
        let root = scratch("bounded-models");
        fs::create_dir_all(crate::store::config_dir(&root)).unwrap();
        let doc = r#"{"host":{"prices":{"m":[1.0,2.0]}}}"#;
        let path = crate::store::config(&root, "models.json");
        fs::write(&path, doc).unwrap();
        assert_eq!(
            crate::prompt::tune::model_price(&root, "m"),
            Some((1.0, 2.0))
        );
        fs::write(&path, format!("{doc}{}", " ".repeat(STATE_MAX as usize))).unwrap();
        assert_eq!(crate::prompt::tune::model_price(&root, "m"), None);
    }

    #[test]
    fn oversize_market_cache_is_not_valued() {
        let root = scratch("bounded-value");
        fs::create_dir_all(crate::store::market_dir(&root)).unwrap();
        let doc = r#"{"date":"2026-12-20"}"#;
        let path = crate::store::market_prices(&root);
        fs::write(&path, doc).unwrap();
        assert!(crate::report::value::market(&root).is_some());
        fs::write(&path, format!("{doc}{}", " ".repeat(STATE_MAX as usize))).unwrap();
        assert!(crate::report::value::market(&root).is_none());
    }
}
