// SPDX-License-Identifier: BSD-3-Clause
//! Aider chat-history adapter for the OpenRouter coders (GLM-OR, Qwen-OR,
//! Ember-OR, Flint-OR, DeepSeek-OR).
//!
//! Aider appends one `> Tokens: N sent, M received. Cost: $x message, $y
//! session.` line to the project's `.aider.chat.history.md` after every model
//! response. Each line becomes one turn: `N` counts the whole prompt with no
//! fresh/cached split, `M` is the completion count, `$x` the per-message cost
//! and `$y` the cumulative session cost. Aider records nothing else, so the
//! model, turn and run IDs, cached and reasoning tokens and the session start
//! stay `None` and surface as "unsupported". The file's modification time is
//! the only timing evidence: it becomes the session end and gates `since`.
//! The walk below `home` never enters a dot directory and is bounded by depth
//! and directory count.

use chrono::{DateTime, Utc};
use std::{
    collections::VecDeque,
    ffi::OsStr,
    fs::{self, File},
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use super::{Report, Reported, Session, SessionAdapter, Span, Turn, Usage};

/// The chat-history file Aider keeps at the root of the project it edits.
const HISTORY_FILE: &str = ".aider.chat.history.md";
/// How deep below `home` the scan looks for project roots.
const MAX_DEPTH: usize = 10;
/// How many directories one scan may read, bounding the walk.
const MAX_DIRS: usize = 10_000;

/// Reads Aider chat histories under `home` into the shared session shape.
pub struct Aider;

impl SessionAdapter for Aider {
    fn scan(&self, home: &Path, since: Option<DateTime<Utc>>) -> io::Result<Report> {
        let mut report = Report::default();
        for path in history_files(home, MAX_DEPTH, MAX_DIRS)? {
            let Ok(meta) = fs::metadata(&path) else {
                report.unknown += 1;
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let end = modified_at(&meta);
            if let (Some(since), Some(end)) = (since, end)
                && end < since
            {
                continue;
            }
            scan_file(&path, home, end, &mut report);
        }
        Ok(report)
    }
}

/// One `> Tokens: ...` record from a chat history.
struct TokenLine {
    sent: u64,
    received: u64,
    message_cost: Option<f64>,
    session_cost: Option<f64>,
}

/// Turns one history file into one session. A file that cannot be opened or
/// read counts as `unknown`; a token line that does not parse counts as
/// `malformed`.
fn scan_file(path: &Path, home: &Path, end: Option<DateTime<Utc>>, report: &mut Report) {
    let Ok(file) = File::open(path) else {
        report.unknown += 1;
        return;
    };
    let mut turns = Vec::new();
    if collect_turns(BufReader::new(file), &mut turns, report).is_err() {
        report.unknown += 1;
    }
    let relative = path.strip_prefix(home).unwrap_or(path);
    report.sessions.push(Session {
        summary: None,
        span: Some(Span { start: None, end }),
        session_id: Some(relative.to_string_lossy().into_owned()),
        run_id: None,
        turns,
    });
}

/// Parses token lines from `reader` into `turns`, one turn per line. Markdown
/// content is ignored; a token line that fails to parse makes `read_records`
/// count it as malformed.
fn collect_turns(
    reader: impl BufRead,
    turns: &mut Vec<Turn>,
    report: &mut Report,
) -> io::Result<()> {
    super::read_records(reader, report, |line, _report| {
        let line = strip_eol(line);
        if !is_token_line(line) {
            return Some(());
        }
        let text = std::str::from_utf8(line).ok()?;
        let tokens = parse_tokens(text)?;
        turns.push(turn_from(tokens));
        Some(())
    })
}

/// Recognizes a token line by its `>` and `Tokens:` prefix alone.
fn is_token_line(line: &[u8]) -> bool {
    line.strip_prefix(b">")
        .is_some_and(|rest| rest.trim_ascii_start().starts_with(b"Tokens:"))
}

/// Drops one trailing `\n` and then one trailing `\r`.
fn strip_eol(buf: &[u8]) -> &[u8] {
    let line = buf.strip_suffix(b"\n").unwrap_or(buf);
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// Parses `> Tokens: N sent, M received. Cost: $x message, $y session.` The
/// cost sentence is optional; anything left over fails the whole line.
fn parse_tokens(line: &str) -> Option<TokenLine> {
    let rest = line
        .strip_prefix('>')?
        .trim_start()
        .strip_prefix("Tokens:")?;
    let (sent, rest) = number(rest)?;
    let rest = word(rest, "sent,")?;
    let (received, rest) = number(rest)?;
    let rest = word(rest, "received.")?;
    let rest = rest.trim_start();
    let (message_cost, session_cost) = if rest.is_empty() {
        (None, None)
    } else {
        let rest = word(rest, "Cost:")?;
        let (message_cost, rest) = dollars(rest)?;
        let rest = word(rest, "message,")?;
        let (session_cost, rest) = dollars(rest)?;
        let rest = word(rest, "session.")?;
        if !rest.trim_start().is_empty() {
            return None;
        }
        (Some(message_cost), Some(session_cost))
    };
    Some(TokenLine {
        sent,
        received,
        message_cost,
        session_cost,
    })
}

/// Skips leading whitespace, takes the ASCII digits and parses them as `u64`.
fn number(rest: &str) -> Option<(u64, &str)> {
    let rest = rest.trim_start();
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    let (digits, rest) = rest.split_at(end);
    let value: u64 = digits.parse().ok()?;
    Some((value, rest))
}

/// Skips leading whitespace and removes `literal`.
fn word<'a>(rest: &'a str, literal: &str) -> Option<&'a str> {
    rest.trim_start().strip_prefix(literal)
}

/// Reads a dollar amount: `$` then digits with at most one decimal point.
fn dollars(rest: &str) -> Option<(f64, &str)> {
    let rest = word(rest, "$")?;
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    let (text, rest) = rest.split_at(end);
    let value: f64 = text.parse().ok()?;
    value.is_finite().then_some((value, rest))
}

/// Maps one parsed record onto the shared turn shape. Aider reports the whole
/// prompt and the completion count only; every other usage field stays
/// unavailable.
fn turn_from(line: TokenLine) -> Turn {
    Turn {
        reported: Some(Reported {
            prompt_tokens: line.sent,
            rounded: false,
            cost_usd: line.message_cost,
            session_cost_usd: line.session_cost,
        }),
        turn_id: None,
        model: None,
        effort: None,
        usage: Usage {
            input_tokens: None,
            cached_input_tokens: None,
            output_tokens: Some(line.received),
            reasoning_output_tokens: None,
        },
    }
}

/// The file's modification time, when it is a representable UTC instant.
fn modified_at(meta: &fs::Metadata) -> Option<DateTime<Utc>> {
    let since_epoch = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    DateTime::from_timestamp(
        i64::try_from(since_epoch.as_secs()).ok()?,
        since_epoch.subsec_nanos(),
    )
}

/// Finds chat-history files under `root`: a breadth-first walk that reads at
/// most `max_dirs` directories, descends at most `max_depth` levels and never
/// enters a directory whose name starts with `.`. The result is sorted. Only
/// an error on `root` itself fails the scan; unreadable subdirectories are
/// skipped.
fn history_files(root: &Path, max_depth: usize, max_dirs: usize) -> io::Result<Vec<PathBuf>> {
    match root.symlink_metadata() {
        Ok(m) if !m.is_dir() => return Ok(Vec::new()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        result => {
            result?;
        }
    }
    let mut found = Vec::new();
    let mut queue = VecDeque::new();
    queue.push_back((root.to_path_buf(), 0));
    let mut visited = 0;
    while let Some((dir, depth)) = queue.pop_front() {
        if visited >= max_dirs {
            break;
        }
        visited += 1;
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if depth == 0 => return Err(e),
            Err(_) => continue,
        };
        let mut children = Vec::new();
        for entry in entries {
            let Ok(entry) = entry else {
                continue;
            };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            let Some(name) = path.file_name().and_then(OsStr::to_str) else {
                continue;
            };
            if kind.is_dir() {
                if depth < max_depth && !name.starts_with('.') {
                    children.push(path);
                }
            } else if kind.is_file() && name == HISTORY_FILE {
                found.push(path);
            }
        }
        children.sort();
        queue.extend(children.into_iter().map(|path| (path, depth + 1)));
    }
    found.sort();
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A temporary home directory, removed on drop.
    struct Home(PathBuf);

    impl Home {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "aeon-t382-{tag}-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).expect("create temp home");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_history(dir: &Path, text: impl AsRef<[u8]>) -> PathBuf {
        fs::create_dir_all(dir).expect("create worktree");
        let path = dir.join(HISTORY_FILE);
        fs::write(&path, text).expect("write history");
        path
    }

    fn relative(home: &Path, path: &Path) -> String {
        path.strip_prefix(home)
            .unwrap_or(path)
            .to_string_lossy()
            .into_owned()
    }

    /// Pins a history file's modification time to `secs` after the epoch, so
    /// the `since` gate is checked against fixed times, not the system clock.
    fn set_modified(path: &Path, secs: u64) {
        let file = File::options()
            .write(true)
            .open(path)
            .expect("open history");
        file.set_modified(UNIX_EPOCH + std::time::Duration::from_secs(secs))
            .expect("set modification time");
    }

    #[test]
    fn scan_collects_one_turn_per_token_line() {
        let home = Home::new("scan");
        let path = write_history(
            &home.path().join("wt-glm").join("T382"),
            [
                "# aider chat history\n",
                "#### $ 0.1\n",
                "#### prompt text\n",
                "> Added src/main.rs\n",
                "> Tokens: 120 sent, 35 received. Cost: $0.0175 message, $0.042 session.\n",
                "#### $ 0.2\n",
                "> Tokens: 240 sent, 60 received. Cost: $0.03 message, $0.072 session.\n",
                "> Tokens: 90 sent, 15 received.\n",
            ]
            .concat(),
        );
        let report = Aider.scan(home.path(), None).expect("scan");
        assert_eq!(report.sessions.len(), 1);
        assert_eq!(report.malformed, 0);
        assert_eq!(report.unknown, 0);
        let session = &report.sessions[0];
        assert_eq!(
            session.session_id.as_deref(),
            Some(relative(home.path(), &path).as_str())
        );
        assert_eq!(session.run_id, None);
        assert!(session.summary.is_none());
        let span = session.span.as_ref().expect("span");
        assert!(span.start.is_none());
        assert!(span.end.is_some());
        assert_eq!(session.turns.len(), 3);
        let first = session.turns[0].reported.as_ref().expect("reported");
        assert_eq!(first.prompt_tokens, 120);
        assert_eq!(first.cost_usd, Some(0.0175));
        assert_eq!(first.session_cost_usd, Some(0.042));
        assert!(!first.rounded);
        assert_eq!(session.turns[0].turn_id, None);
        assert_eq!(session.turns[0].model, None);
        assert_eq!(session.turns[0].usage.input_tokens, None);
        assert_eq!(session.turns[0].usage.cached_input_tokens, None);
        assert_eq!(session.turns[0].usage.output_tokens, Some(35));
        assert_eq!(session.turns[0].usage.reasoning_output_tokens, None);
        let second = session.turns[1].reported.as_ref().expect("reported");
        assert_eq!(second.prompt_tokens, 240);
        assert_eq!(session.turns[1].usage.output_tokens, Some(60));
        let third = session.turns[2].reported.as_ref().expect("reported");
        assert_eq!(third.prompt_tokens, 90);
        assert_eq!(third.cost_usd, None);
        assert_eq!(third.session_cost_usd, None);
        let totals = session.totals();
        assert_eq!(totals.output_tokens, Some(110));
        assert_eq!(totals.input_tokens, None);
        let json = session.to_json();
        assert_eq!(json["usage"]["prompt_tokens"], 450);
        assert_eq!(json["usage"]["cost_usd"], "unsupported");
        assert_eq!(json["usage"]["rounded"], false);
    }

    #[test]
    fn unrecorded_fields_surface_as_unsupported() {
        let home = Home::new("json");
        let path = write_history(
            &home.path().join("proj"),
            "> Tokens: 512 sent, 128 received. Cost: $0.25 message, $1.75 session.\n",
        );
        let report = Aider.scan(home.path(), None).expect("scan");
        let json = report.sessions[0].to_json();
        assert_eq!(json["session_id"], relative(home.path(), &path));
        assert_eq!(json["run_id"], "unsupported");
        assert_eq!(json["model"], "unsupported");
        assert_eq!(json["start"], "unsupported");
        assert!(json["end"].is_string());
        assert_eq!(json["usage"]["input_tokens"], "unsupported");
        assert_eq!(json["usage"]["cached_input_tokens"], "unsupported");
        assert_eq!(json["usage"]["reasoning_output_tokens"], "unsupported");
        assert_eq!(json["usage"]["output_tokens"], 128);
        assert_eq!(json["usage"]["prompt_tokens"], 512);
        assert_eq!(json["usage"]["rounded"], false);
        assert_eq!(json["usage"]["cost_usd"], 1.75);
        let turn = &json["turns"][0];
        assert_eq!(turn["turn_id"], "unsupported");
        assert_eq!(turn["model"], "unsupported");
        assert_eq!(turn.get("effort"), Some(&serde_json::Value::Null));
        assert_eq!(turn["usage"]["prompt_tokens"], 512);
        assert_eq!(turn["usage"]["cost_usd"], 0.25);
        assert_eq!(turn["usage"]["rounded"], false);
    }

    #[test]
    fn since_gates_files_by_modification_time() {
        let home = Home::new("since");
        let stale = write_history(
            &home.path().join("alpha"),
            "> Tokens: 10 sent, 2 received.\n",
        );
        let fresh = write_history(
            &home.path().join("beta"),
            "> Tokens: 20 sent, 4 received.\n",
        );
        set_modified(&stale, 1_700_000_000);
        set_modified(&fresh, 1_700_000_600);
        let early = DateTime::from_timestamp(1_700_000_000, 0).expect("time");
        let late = DateTime::from_timestamp(1_700_000_600, 0).expect("time");
        let report = Aider.scan(home.path(), Some(late)).expect("scan");
        assert_eq!(report.sessions.len(), 1);
        assert_eq!(
            report.sessions[0].session_id.as_deref(),
            Some(relative(home.path(), &fresh).as_str())
        );
        assert_eq!(report.sessions[0].turns[0].usage.output_tokens, Some(4));
        let all = Aider.scan(home.path(), Some(early)).expect("scan");
        assert_eq!(all.sessions.len(), 2);
        let after = late + chrono::TimeDelta::try_seconds(1).expect("second");
        let none = Aider.scan(home.path(), Some(after)).expect("scan");
        assert!(none.sessions.is_empty());
    }

    #[test]
    fn unparsable_token_lines_count_as_malformed() {
        let home = Home::new("malformed");
        write_history(
            &home.path().join("w"),
            [
                "> Tokens: 7 sent, 3 received. Cost: $0.01 message.\n",
                "> Tokens: sent, 3 received.\n",
                "> Tokens: 7 sent, received.\n",
                "> Tokens: 7 sent 3 received.\n",
                "> Tokens: 99999999999999999999999 sent, 1 received.\n",
                "> Tokens: 7 sent, 3 received. Cost: $free message, $0 session.\n",
                "> Tokens: 7 sent, 3 received. Cost: $0.1 message, $0.2 session\n",
                "> Tokens: 7 sent, 3 received. extra\n",
                "> Tokens: 7 sent, 3 received.\n",
                "Tokens: 7 sent, 3 received.\n",
                "> not a token record\n",
            ]
            .concat(),
        );
        let report = Aider.scan(home.path(), None).expect("scan");
        assert_eq!(report.malformed, 8);
        assert_eq!(report.unknown, 0);
        assert_eq!(report.sessions.len(), 1);
        let session = &report.sessions[0];
        assert_eq!(session.turns.len(), 1);
        assert_eq!(
            session.turns[0]
                .reported
                .as_ref()
                .expect("reported")
                .prompt_tokens,
            7
        );
        assert_eq!(session.turns[0].usage.output_tokens, Some(3));
    }

    #[test]
    fn oversized_line_is_skipped_and_counted() {
        let home = Home::new("oversize");
        let mut text = String::from("> Tokens: 11 sent, 5 received.\n> ");
        text.push_str(&"x".repeat(1024 * 1024 + 8));
        text.push_str("\n> Tokens: 13 sent, 6 received.\n");
        write_history(&home.path().join("w"), text);
        let report = Aider.scan(home.path(), None).expect("scan");
        assert_eq!(report.malformed, 1);
        let session = &report.sessions[0];
        assert_eq!(session.turns.len(), 2);
        assert_eq!(session.turns[0].usage.output_tokens, Some(5));
        assert_eq!(session.turns[1].usage.output_tokens, Some(6));
    }

    #[test]
    fn walk_skips_hidden_directories() {
        let home = Home::new("hidden");
        write_history(
            &home.path().join("liminal").join("aeon").join("wt-or"),
            "> Tokens: 21 sent, 9 received.\n",
        );
        write_history(
            &home.path().join(".cache"),
            "> Tokens: 1 sent, 1 received.\n",
        );
        let report = Aider.scan(home.path(), None).expect("scan");
        assert_eq!(report.sessions.len(), 1);
        assert_eq!(report.sessions[0].turns[0].usage.output_tokens, Some(9));
    }

    #[test]
    fn walk_stops_at_the_depth_limit() {
        let home = Home::new("depth");
        let deep = home.path().join("a").join("b").join("c");
        let path = write_history(&deep, "> Tokens: 2 sent, 2 received.\n");
        assert!(history_files(home.path(), 2, 100).expect("walk").is_empty());
        let found = history_files(home.path(), 3, 100).expect("walk");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0], path);
    }

    #[test]
    fn walk_stops_at_the_directory_cap() {
        let home = Home::new("cap");
        write_history(home.path(), "> Tokens: 3 sent, 3 received.\n");
        write_history(&home.path().join("sub"), "> Tokens: 4 sent, 4 received.\n");
        assert_eq!(history_files(home.path(), 10, 1).expect("walk").len(), 1);
        assert_eq!(history_files(home.path(), 10, 2).expect("walk").len(), 2);
        assert!(history_files(home.path(), 10, 0).expect("walk").is_empty());
    }

    #[test]
    fn scan_tolerates_absent_or_unrelated_home() {
        let home = Home::new("absent");
        let missing = Aider.scan(&home.path().join("nope"), None).expect("scan");
        assert!(missing.sessions.is_empty());
        let plain = home.path().join("notes.txt");
        fs::write(&plain, "> Tokens: 1 sent, 1 received.\n").expect("write");
        let report = Aider.scan(&plain, None).expect("scan");
        assert!(report.sessions.is_empty());
        assert_eq!(report.malformed, 0);
        assert_eq!(report.unknown, 0);
    }

    #[test]
    fn unopenable_history_file_counts_unknown() {
        let home = Home::new("ghost");
        let mut report = Report::default();
        scan_file(
            &home.path().join("ghost").join(HISTORY_FILE),
            home.path(),
            None,
            &mut report,
        );
        assert_eq!(report.unknown, 1);
        assert!(report.sessions.is_empty());
    }

    #[test]
    fn read_error_keeps_parsed_turns_and_fails() {
        struct Failing {
            data: Vec<u8>,
            failed: bool,
        }
        impl Read for Failing {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.failed {
                    return Err(io::Error::other("read failed"));
                }
                let n = self.data.as_slice().read(buf)?;
                self.failed = n > 0;
                Ok(n)
            }
        }
        impl BufRead for Failing {
            fn fill_buf(&mut self) -> io::Result<&[u8]> {
                if self.failed {
                    return Err(io::Error::other("read failed"));
                }
                Ok(&self.data)
            }
            fn consume(&mut self, n: usize) {
                self.data.drain(..n);
                self.failed = true;
            }
        }
        let mut report = Report::default();
        let mut turns = Vec::new();
        let data = b"> Tokens: 44 sent, 12 received.\n> Tokens: 55 sent, 13 received.\n".to_vec();
        let result = collect_turns(
            Failing {
                data,
                failed: false,
            },
            &mut turns,
            &mut report,
        );
        assert!(result.is_err());
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].usage.output_tokens, Some(12));
        assert_eq!(report.malformed, 0);
    }

    #[test]
    fn one_session_per_history_file_in_path_order() {
        let home = Home::new("multi");
        let mut expected = Vec::new();
        for (name, sent, received) in [("wt-qwen", 31, 7), ("wt-ember", 22, 5), ("wt-flint", 19, 4)]
        {
            let path = write_history(
                &home.path().join(name),
                format!("> Tokens: {sent} sent, {received} received.\n"),
            );
            expected.push(relative(home.path(), &path));
        }
        expected.sort();
        let report = Aider.scan(home.path(), None).expect("scan");
        let ids: Vec<_> = report
            .sessions
            .iter()
            .map(|s| s.session_id.clone().expect("id"))
            .collect();
        assert_eq!(ids, expected);
        let outputs: Vec<_> = report
            .sessions
            .iter()
            .map(|s| s.turns[0].usage.output_tokens)
            .collect();
        assert_eq!(outputs, [Some(5), Some(4), Some(7)]);
    }

    #[test]
    fn windows_line_endings_parse() {
        let home = Home::new("crlf");
        write_history(
            &home.path().join("w"),
            [
                "> Tokens: 64 sent, 16 received. Cost: $0.5 message, $2.25 session.\r\n",
                "> Tokens: 32 sent, 8 received.\r\n",
            ]
            .concat(),
        );
        let report = Aider.scan(home.path(), None).expect("scan");
        assert_eq!(report.malformed, 0);
        let session = &report.sessions[0];
        assert_eq!(session.turns.len(), 2);
        let first = session.turns[0].reported.as_ref().expect("reported");
        assert_eq!(first.session_cost_usd, Some(2.25));
        let second = session.turns[1].reported.as_ref().expect("reported");
        assert_eq!(second.cost_usd, None);
        assert_eq!(session.totals().output_tokens, Some(24));
    }

    #[test]
    fn history_without_token_lines_is_an_empty_session() {
        let home = Home::new("quiet");
        write_history(
            &home.path().join("fresh"),
            "# aider chat history\n#### $ abc123\n> Added readme.md\n",
        );
        let report = Aider.scan(home.path(), None).expect("scan");
        assert_eq!(report.sessions.len(), 1);
        let session = &report.sessions[0];
        assert!(session.turns.is_empty());
        let totals = session.totals();
        assert_eq!(totals.input_tokens, None);
        assert_eq!(totals.cached_input_tokens, None);
        assert_eq!(totals.output_tokens, None);
        assert_eq!(totals.reasoning_output_tokens, None);
        assert_eq!(report.malformed, 0);
        assert_eq!(report.unknown, 0);
    }

    #[test]
    fn invalid_utf8_token_line_counts_malformed() {
        let home = Home::new("utf8");
        let mut bytes = b"plain \xff content\n".to_vec();
        bytes.extend_from_slice(b"> Tokens: 5 sent, 2\xff received.\n");
        bytes.extend_from_slice(b"> Tokens: 6 sent, 3 received.\n");
        write_history(&home.path().join("w"), bytes);
        let report = Aider.scan(home.path(), None).expect("scan");
        assert_eq!(report.malformed, 1);
        let session = &report.sessions[0];
        assert_eq!(session.turns.len(), 1);
        assert_eq!(session.turns[0].usage.output_tokens, Some(3));
    }

    #[test]
    fn parse_accepts_varied_spacing_and_missing_costs() {
        let zero = parse_tokens("> Tokens: 0 sent, 0 received.").expect("parse");
        assert_eq!((zero.sent, zero.received), (0, 0));
        assert_eq!(zero.message_cost, None);
        assert_eq!(zero.session_cost, None);
        let big = parse_tokens(
            "> Tokens: 4294967296 sent, 7 received. Cost: $0.0001 message, $12.5 session.",
        )
        .expect("parse");
        assert_eq!(big.sent, 4294967296);
        assert_eq!(big.received, 7);
        assert_eq!(big.message_cost, Some(0.0001));
        assert_eq!(big.session_cost, Some(12.5));
        let tight = parse_tokens(">Tokens:\t9 sent, 8 received.").expect("parse");
        assert_eq!(tight.sent, 9);
        assert_eq!(tight.received, 8);
    }

    #[test]
    fn parse_rejects_broken_lines() {
        for line in [
            "Tokens: 1 sent, 2 received.",
            "> Tokens: 1 sent, 2 received",
            "> Tokens: 1 sent 2 received.",
            "> Tokens: -1 sent, 2 received.",
            "> Tokens: 1.5 sent, 2 received.",
            "> Tokens: 1 sent, 2 received. Cost: $1 message, $2 session",
            "> Tokens: 1 sent, 2 received. Cost: $1 message.",
            "> Tokens: 1 sent, 2 received. Cost: message, $2 session.",
            "> Tokens: 1 sent, 2 received. Cost: $1.2.3 message, $2 session.",
            "> token: 1 sent, 2 received.",
        ] {
            assert!(parse_tokens(line).is_none(), "accepted: {line}");
        }
    }

    #[test]
    fn eol_stripping_handles_lf_and_crlf() {
        assert_eq!(strip_eol(b"session.\n"), b"session.".as_slice());
        assert_eq!(strip_eol(b"session.\r\n"), b"session.".as_slice());
        assert_eq!(strip_eol(b"session."), b"session.".as_slice());
        assert_eq!(strip_eol(b"\r\n"), b"".as_slice());
    }
}
