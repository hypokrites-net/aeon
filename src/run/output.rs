// SPDX-License-Identifier: BSD-3-Clause
//! What a run printed, as its logs keep it: a log that does not grow without
//! end, its last lines for a view, and `aeon log --follow`.
use super::{background, condition, scrub};
use serde_json::Value;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, IsTerminal, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) const FILES: [&str; 2] = ["stdout.log", "stderr.log"];

/// The most that each log of a run without a window holds. The run may go on
/// for weeks with nobody who sees what it prints.
const MOST: u64 = 64 << 20;

/// The first line of a log that has lost its oldest part: how many bytes of
/// what was printed are no more in it.
const DROPPED: &str = "[aeon: dropped ";
const BYTES: &str = " bytes before this]\n";

fn head(dropped: u64) -> String {
    match dropped {
        0 => String::new(),
        n => format!("{DROPPED}{n}{BYTES}"),
    }
}

/// How many bytes the log has lost, and how long the line is that says so.
fn dropped(file: &mut File) -> io::Result<(u64, u64)> {
    let mut start = Vec::new();
    file.seek(SeekFrom::Start(0))?;
    file.take(64).read_to_end(&mut start)?;
    let start = String::from_utf8_lossy(&start);
    let count = start.strip_prefix(DROPPED).and_then(|rest| {
        let (count, _) = rest.split_once(BYTES)?;
        count.parse().ok()
    });
    let count = count.unwrap_or(0);
    Ok((count, head(count).len() as u64))
}

/// One log of a run while the run writes it.
pub(super) struct Log {
    path: PathBuf,
    file: File,
    size: u64,
    most: Option<u64>,
}

impl Log {
    /// `on`: what stands in it stays, and the run goes on behind it.
    pub fn open(path: &Path, on: bool) -> io::Result<Self> {
        let most = background::inside().then_some(MOST);
        Self::within(path, on, most)
    }

    fn within(path: &Path, on: bool, most: Option<u64>) -> io::Result<Self> {
        let mut options = File::options();
        let options = options.create(true).read(true).write(true).truncate(!on);
        let mut file = options.open(path)?;
        let size = file.seek(SeekFrom::End(0))?;
        Ok(Self {
            path: path.to_owned(),
            file,
            size,
            most,
        })
    }

    pub fn len(&self) -> u64 {
        self.size
    }

    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        if let Some(most) = self.most
            && self.size + bytes.len() as u64 > most
            && self.shorten().is_err()
        {
            // All of it is still there. It is tried again a little later, not
            // at every line.
            self.most = Some(self.size + most / 8);
        }
        self.file.write_all(bytes)?;
        self.size += bytes.len() as u64;
        self.file.flush()
    }

    /// Leave the newer half, from the start of a line where one is near. The
    /// log is replaced by a new file that is whole: an end or a full disk
    /// meanwhile loses nothing. An error: the log is as it was.
    fn shorten(&mut self) -> io::Result<()> {
        let done = self.replace();
        self.file.seek(SeekFrom::End(0))?;
        done
    }

    fn replace(&mut self) -> io::Result<()> {
        let (before, line) = dropped(&mut self.file)?;
        let mut from = line.max(self.size / 2);
        let mut rest = Vec::new();
        self.file.seek(SeekFrom::Start(from))?;
        self.file.read_to_end(&mut rest)?;
        let near = &rest[..rest.len().min(1 << 16)];
        let cut = near.iter().position(|b| *b == b'\n').map_or(0, |at| at + 1);
        from += cut as u64;
        let mut text = head(before.saturating_add(from - line)).into_bytes();
        text.extend(&rest[cut..]);
        crate::files::replace_with(&self.path, |new| new.write_all(&text))?;
        self.file = File::options().read(true).write(true).open(&self.path)?;
        self.size = text.len() as u64;
        Ok(())
    }
}

/// A terminal that is given text alone: on Windows it takes nothing else, and
/// a program may print bytes that are none.
struct Text<W> {
    to: W,
    /// The first bytes of a character that is not whole yet.
    half: Vec<u8>,
}

impl<W: Write> Write for Text<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.half.extend(bytes);
        let mut text = String::new();
        let mut rest = &self.half[..];
        while !rest.is_empty() {
            let Err(end) = std::str::from_utf8(rest) else {
                text.push_str(&String::from_utf8_lossy(rest));
                rest = &[];
                break;
            };
            let (good, bad) = rest.split_at(end.valid_up_to());
            text.push_str(&String::from_utf8_lossy(good));
            let Some(wrong) = end.error_len() else {
                rest = bad;
                break;
            };
            text.push(char::REPLACEMENT_CHARACTER);
            rest = &bad[wrong..];
        }
        self.half = rest.to_vec();
        self.to.write_all(text.as_bytes())?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.to.flush()
    }
}

/// Where a log is passed on to: a file or a program gets every byte.
fn shown(to: impl Write + 'static, terminal: bool) -> Box<dyn Write> {
    match terminal {
        true => Box::new(Text {
            to,
            half: Vec::new(),
        }),
        false => Box::new(to),
    }
}

/// The text of a line without what moves the cursor or sets colours. Of a
/// line that was written over, what stood there last.
fn plain(line: &str) -> String {
    let line = line.trim_end_matches('\r');
    let line = line.rsplit('\r').next().unwrap_or_default();
    let mut text = String::new();
    let mut rest = line.chars().peekable();
    while let Some(c) = rest.next() {
        match c {
            '\x1b' => match rest.next() {
                // Up to the letter that ends it.
                Some('[') => _ = rest.find(|c| ('@'..='~').contains(c)),
                // Up to its bell, or to the escape that ends it.
                Some(']') => {
                    while let Some(c) = rest.next() {
                        if c == '\x07' || c == '\x1b' && rest.next_if_eq(&'\\').is_some() {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\t' => text.push(' '),
            c if c.is_control() => {}
            c => text.push(c),
        }
    }
    text.trim_end().to_owned()
}

/// The last lines, at most `most`, that the run in `dir` printed: on its
/// output, and on its error output.
pub(crate) fn last(dir: &Path, most: usize) -> [Vec<String>; 2] {
    const END: u64 = 16 << 10;
    FILES.map(|name| {
        let read = || -> io::Result<Vec<u8>> {
            let mut file = File::open(dir.join(name))?;
            let from = file.metadata()?.len().saturating_sub(END);
            file.seek(SeekFrom::Start(from))?;
            let mut bytes = Vec::new();
            file.take(END).read_to_end(&mut bytes)?;
            // A line that is cut at its front is none.
            if from > 0
                && let Some(at) = bytes.iter().position(|b| *b == b'\n')
            {
                bytes.drain(..=at);
            }
            Ok(bytes)
        };
        let bytes = read().unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        let lines = text.lines().map(plain).filter(|line| !line.is_empty());
        let lines: Vec<_> = lines.collect();
        lines[lines.len().saturating_sub(most)..].to_vec()
    })
}

/// One log as somebody follows it.
struct Followed {
    path: PathBuf,
    /// How much of all that was ever printed has been passed on.
    seen: u64,
}

impl Followed {
    /// Pass on what is new; whether there was something.
    fn step(&mut self, to: &mut dyn Write) -> io::Result<bool> {
        const PART: u64 = 1 << 16;
        let mut file = match File::open(&self.path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            file => file?,
        };
        let (lost, line) = dropped(&mut file)?;
        // What was dropped before it was passed on is gone.
        self.seen = self.seen.max(lost);
        file.seek(SeekFrom::Start(line + self.seen - lost))?;
        let mut bytes = Vec::new();
        file.take(PART).read_to_end(&mut bytes)?;
        // The log was shortened between the two reads: once more, later.
        if dropped(&mut File::open(&self.path)?)?.0 != lost {
            return Ok(true);
        }
        to.write_all(&bytes)?;
        to.flush()?;
        self.seen += bytes.len() as u64;
        Ok(!bytes.is_empty())
    }
}

/// How a run that is followed stands.
#[derive(Debug, PartialEq, Eq)]
enum Stands {
    GoesOn,
    /// Its end, with the code of its command where the log has one.
    Ended(Option<i64>),
    Sleeps,
}

/// Reads the rows that are added to the action log.
struct Rows {
    path: PathBuf,
    at: u64,
    half: Vec<u8>,
    stands: Stands,
}

impl Rows {
    fn new(dir: &Path) -> Self {
        Self {
            path: dir.join("actions.jsonl"),
            at: 0,
            half: Vec::new(),
            stands: Stands::GoesOn,
        }
    }

    fn read(&mut self) -> io::Result<()> {
        let mut file = File::open(&self.path)?;
        file.seek(SeekFrom::Start(self.at))?;
        let mut new = Vec::new();
        self.at += file.read_to_end(&mut new)? as u64;
        self.half.extend(new);
        while let Some(end) = self.half.iter().position(|b| *b == b'\n') {
            let line: Vec<_> = self.half.drain(..=end).collect();
            let Ok(row) = serde_json::from_slice::<Value>(&line) else {
                continue;
            };
            match row["type"].as_str() {
                Some("end") => self.stands = Stands::Ended(row["exit_code"].as_i64()),
                Some("start" | "woken") => self.stands = Stands::GoesOn,
                Some("hibernated") => self.stands = Stands::Sleeps,
                _ => {}
            }
        }
        Ok(())
    }
}

/// Pass on what the run in `dir` prints until it ends; what is said then.
/// `wait` waits a moment, and says why nobody writes the log any more when
/// that is so.
fn follow(
    dir: &Path,
    out: &mut dyn Write,
    err: &mut dyn Write,
    mut wait: impl FnMut() -> Option<String>,
) -> io::Result<String> {
    let [mut one, mut two] = FILES.map(|name| Followed {
        path: dir.join(name),
        seen: 0,
    });
    let mut rows = Rows::new(dir);
    let mut lost = None;
    loop {
        // First how it stands: all that was printed is in the logs before the
        // log says that the run has ended.
        rows.read()?;
        while one.step(out)? | two.step(err)? {}
        match &rows.stands {
            Stands::Ended(Some(code)) => return Ok(format!("the run has ended with {code}")),
            Stands::Ended(None) => return Ok("the run has ended".into()),
            Stands::Sleeps => {
                return Ok("the run sleeps: `aeon wake` lets it go on".into());
            }
            Stands::GoesOn => {}
        }
        if let Some(why) = lost {
            return Ok(format!("the run is lost: {why}"));
        }
        lost = wait();
    }
}

/// `aeon log --follow RUN-ID [--root DIR]`: what to say at its end.
pub fn execute(args: Vec<OsString>) -> io::Result<String> {
    let (mut root, mut id) = (None, None);
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--follow") => {}
            Some("--root") => {
                root = Some(PathBuf::from(args.next().ok_or_else(crate::wrong_line)?));
            }
            Some(s) if !s.starts_with('-') && id.is_none() => id = Some(s.to_owned()),
            _ => return Err(crate::wrong_line()),
        }
    }
    let id = id.ok_or_else(crate::wrong_line)?;
    let root = root.unwrap_or_else(crate::store::default_root);
    let dirs = scrub::folders(&root, Some(&id))?;
    // Of a run that was started again under its ID, the newest log.
    let at = |dir: &PathBuf| {
        let log = dir.join("actions.jsonl").metadata();
        log.and_then(|m| m.modified()).ok()
    };
    let newest = dirs.into_iter().max_by_key(at);
    let dir = newest.ok_or(io::ErrorKind::NotFound)?;
    let mut turns = 0_u32;
    let wait = || {
        std::thread::sleep(Duration::from_millis(200));
        turns += 1;
        // The list of all processes costs more than a look at a file.
        if !turns.is_multiple_of(25) {
            return None;
        }
        let machine = condition::machine().ok()?;
        condition::lost(&dir, &machine).ok()?
    };
    let (out, err) = (io::stdout(), io::stderr());
    let (plain_out, plain_err) = (out.is_terminal(), err.is_terminal());
    let (mut out, mut err) = (shown(out, plain_out), shown(err, plain_err));
    let done = follow(&dir, &mut *out, &mut *err, wait);
    match done {
        // Whoever read it has seen enough.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(String::new()),
        done => done,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_with_a_limit_keeps_its_newer_half_and_says_what_is_gone() {
        let dir = crate::scratch::test_dir("output-limit");
        let path = dir.join("stdout.log");
        let mut log = Log::within(&path, false, Some(200)).unwrap();
        let mut all = String::new();
        for n in 0..100 {
            let line = format!("line {n}\n");
            log.write(line.as_bytes()).unwrap();
            all.push_str(&line);
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.len() <= 200, "{}", text.len());
            assert_eq!(log.len(), text.len() as u64);
            // What is left is the end of all that was printed.
            let (lost, head) = dropped(&mut File::open(&path).unwrap()).unwrap();
            assert_eq!(&text[head as usize..], &all[lost as usize..]);
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with(DROPPED) && text.contains("bytes before this]\nline "));
        assert!(text.len() > 80, "too little is left: {text}");
        // It goes on behind what is there, and counts on.
        drop(log);
        let mut log = Log::within(&path, true, Some(200)).unwrap();
        for n in 100..150 {
            let line = format!("line {n}\n");
            log.write(line.as_bytes()).unwrap();
            all.push_str(&line);
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let (lost, head) = dropped(&mut File::open(&path).unwrap()).unwrap();
        assert_eq!(&text[head as usize..], &all[lost as usize..]);
        // Without a limit nothing is dropped, and a new run begins anew.
        let mut log = Log::within(&path, false, None).unwrap();
        log.write(all.as_bytes()).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), all);
    }

    #[test]
    fn a_log_that_cannot_be_shortened_loses_nothing() {
        let dir = crate::scratch::test_dir("output-kept");
        let path = dir.join("stdout.log");
        let mut log = Log::within(&path, false, Some(80)).unwrap();
        // The new file has no place to go to.
        log.path = path.join("nowhere");
        let mut all = String::new();
        for n in 0..40 {
            let line = format!("line {n}\n");
            log.write(line.as_bytes()).unwrap();
            all.push_str(&line);
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), all);
        // When it can be again, it is.
        log.path = path.clone();
        for _ in 0..40 {
            log.write(b"more\n").unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with(DROPPED) && text.ends_with("more\nmore\n"));
    }

    #[test]
    fn a_terminal_gets_text_alone_and_whole_characters() {
        let mut out = Text {
            to: Vec::new(),
            half: Vec::new(),
        };
        let text = "a\u{e4}\u{20ac} z\u{1f980}".as_bytes();
        for byte in text {
            out.write_all(&[*byte]).unwrap();
        }
        assert_eq!(out.to, text);
        out.to.clear();
        out.write_all(b"one \x81\xfe two\xe2\x82").unwrap();
        out.write_all(b"!").unwrap();
        let said = String::from_utf8(out.to).unwrap();
        assert_eq!(said, "one \u{fffd}\u{fffd} two\u{fffd}!");
    }

    #[test]
    fn who_follows_a_log_gets_every_byte_once_also_when_it_is_shortened() {
        let dir = crate::scratch::test_dir("output-follow");
        let path = dir.join("stdout.log");
        let mut followed = Followed {
            path: path.clone(),
            seen: 0,
        };
        let (mut all, mut got) = (Vec::new(), Vec::new());
        // Not there yet.
        assert!(!followed.step(&mut got).unwrap());
        let mut log = Log::within(&path, false, Some(300)).unwrap();
        for n in 0..200 {
            let line = format!("line {n}\n").into_bytes();
            log.write(&line).unwrap();
            all.extend(line);
            if n % 7 == 0 {
                while followed.step(&mut got).unwrap() {}
                assert_eq!(got, all, "{n}");
            }
        }
        // What was dropped before anybody saw it is left out.
        let mut late = Followed { path, seen: 0 };
        let mut some = Vec::new();
        while late.step(&mut some).unwrap() {}
        assert!(all.ends_with(&some) && some.len() > 100 && some.len() < all.len());
    }

    #[test]
    fn following_ends_with_the_run_and_passes_on_all_it_printed() {
        let dir = crate::scratch::test_dir("output-end");
        let add = |name: &str, text: &str| {
            let old = std::fs::read_to_string(dir.join(name)).unwrap_or_default();
            std::fs::write(dir.join(name), old + text).unwrap();
        };
        add("actions.jsonl", "{\"type\":\"start\"}\n");
        add("stdout.log", "one\n");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut turns = 0;
        let said = follow(&dir, &mut out, &mut err, || {
            turns += 1;
            match turns {
                1 => add("stdout.log", "two\n"),
                2 => {
                    add("stderr.log", "wrong\n");
                    // Half a row says nothing yet.
                    add("actions.jsonl", "{\"type\":\"end\",");
                }
                3 => {
                    add("stdout.log", "three\n");
                    add("actions.jsonl", "\"exit_code\":3}\n");
                }
                _ => panic!("it goes on after the end"),
            }
            None
        });
        assert_eq!(said.unwrap(), "the run has ended with 3");
        assert_eq!(String::from_utf8(out).unwrap(), "one\ntwo\nthree\n");
        assert_eq!(String::from_utf8(err).unwrap(), "wrong\n");
        // One that sleeps, and one whose `aeon run` is gone.
        for (row, lost, says) in [
            (
                "hibernated",
                None,
                "the run sleeps: `aeon wake` lets it go on",
            ),
            ("sample", Some("gone"), "the run is lost: gone"),
        ] {
            add("actions.jsonl", "{\"type\":\"woken\"}\n");
            add("actions.jsonl", &format!("{{\"type\":\"{row}\"}}\n"));
            let said = follow(&dir, &mut Vec::new(), &mut Vec::new(), || {
                lost.map(str::to_owned)
            });
            assert_eq!(said.unwrap(), says);
        }
    }

    #[test]
    fn the_last_lines_are_text_alone() {
        let dir = crate::scratch::test_dir("output-last");
        assert_eq!(last(&dir, 3), [Vec::<String>::new(), Vec::new()]);
        let text = "old\n\x1b[1;32mgreen\x1b[0m\r\n10%\r50%\r100%\n\n\x1b]0;title\x07a\tb\x08\n";
        std::fs::write(dir.join("stdout.log"), text).unwrap();
        std::fs::write(dir.join("stderr.log"), "\x1b[2K\nno line end").unwrap();
        let [out, err] = last(&dir, 3);
        assert_eq!(out, ["green", "100%", "a b"]);
        assert_eq!(err, ["no line end"]);
        // Of a long log only the end is read, from the start of a line.
        let long: String = (0..9999).map(|n| format!("line {n}\n")).collect();
        std::fs::write(dir.join("stdout.log"), &long).unwrap();
        let [out, _] = last(&dir, 9999);
        assert!(
            out.len() < 3000 && out[0].starts_with("line "),
            "{}",
            out[0]
        );
        assert_eq!(out.last().unwrap(), "line 9998");
    }
}
