// SPDX-License-Identifier: BSD-3-Clause
//! The form of the settings file: `[section]`, `name = value`, and `#` before
//! what is only for people. A line is changed in its place: the comments, the
//! order and the ends of the lines stay as their owner wrote them.
//!
//! A setting that is not set stands as `#name = value`, without a space, so
//! that it is told from a comment, and setting it takes that line.
use std::ops::Range;

/// What a line says.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Says {
    Nothing,
    /// `#name = ...`
    Off(String),
    Section(String),
    /// A name, and where its value stands in the text.
    Set(String, Range<usize>),
    /// None of these.
    Odd,
}

#[derive(Clone, Debug)]
pub(super) struct Line {
    /// From 1.
    pub number: usize,
    /// The section it stands in, empty above the first one.
    pub section: String,
    /// Its place in the text, without its end.
    pub at: Range<usize>,
    pub says: Says,
}

fn is_name(text: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
    !text.is_empty() && text.bytes().all(plain)
}

/// `name` and where the value begins in `line`.
fn named(line: &str) -> Option<(&str, usize)> {
    let equals = line.find('=')?;
    let name = line[..equals].trim();
    is_name(name).then_some((name, equals + 1))
}

/// Where the value ends: a comment may stand behind it, after a space.
fn value_end(rest: &str) -> usize {
    let (mut quoted, mut space) = (false, true);
    for (at, c) in rest.char_indices() {
        if c == '#' && space && !quoted {
            return at;
        }
        quoted ^= c == '"';
        space = c.is_whitespace();
    }
    rest.len()
}

/// Every line of `text`.
pub(super) fn lines(text: &str) -> Vec<Line> {
    let mut out = Vec::new();
    let (mut start, mut section) = (0, String::new());
    // Notepad may put a mark before the first line.
    let mark = text.len() - text.trim_start_matches('\u{feff}').len();
    for (i, whole) in text.split_inclusive('\n').enumerate() {
        let from = start.max(mark);
        let line = text[from..start + whole.len()].trim_end_matches(['\n', '\r']);
        start += whole.len();
        let bare = line.trim();
        let says = if bare.is_empty() {
            Says::Nothing
        } else if let Some(rest) = bare.strip_prefix('#') {
            match named(rest) {
                Some((name, _)) if rest.starts_with(name) => Says::Off(name.to_owned()),
                _ => Says::Nothing,
            }
        } else if bare.starts_with('[') {
            let name = bare[..value_end(bare)].trim_end();
            match name[1..].strip_suffix(']').map(str::trim) {
                Some(name) if is_name(name) => {
                    section = name.to_owned();
                    Says::Section(name.to_owned())
                }
                _ => Says::Odd,
            }
        } else if let Some((name, at)) = named(line) {
            let rest = &line[at..];
            let rest = &rest[..value_end(rest)];
            let value = rest.trim();
            let at = from + at + (rest.len() - rest.trim_start().len());
            Says::Set(name.to_owned(), at..at + value.len())
        } else {
            Says::Odd
        };
        if says == Says::Odd && bare.starts_with('[') {
            // What follows is in no section that is known.
            section = bare.to_owned();
        }
        out.push(Line {
            number: i + 1,
            section: section.clone(),
            at: from..from + line.len(),
            says,
        });
    }
    out
}

/// One value, without its quotes.
pub(super) fn single(raw: &str) -> Result<String, String> {
    match raw.strip_prefix('"') {
        Some(rest) => match rest.strip_suffix('"') {
            Some(value) if !value.contains('"') => Ok(value.to_owned()),
            _ => Err("a quote sign is missing or too many".into()),
        },
        None if raw.contains('"') => Err("a quote sign is missing or too many".into()),
        None => Ok(raw.to_owned()),
    }
}

/// The values of a list, with commas between them.
pub(super) fn several(raw: &str) -> Result<Vec<String>, String> {
    let (mut out, mut from, mut quoted) = (Vec::new(), 0, false);
    for (at, c) in raw.char_indices().chain([(raw.len(), ',')]) {
        quoted ^= c == '"';
        if c == ',' && (!quoted || at == raw.len()) {
            out.push(single(raw[from..at].trim())?);
            from = at + 1;
        }
    }
    out.retain(|one| !one.is_empty());
    Ok(out)
}

/// `value` as it is written in the file, in quotes where it needs them.
fn quoted(value: &str, list: bool) -> Result<String, String> {
    if value.contains('"') || value.chars().any(char::is_control) {
        return Err("a value has no quote signs and no line ends".into());
    }
    let comment = value_end(value) < value.len();
    let bare = value.trim() == value && !value.is_empty() && !comment;
    Ok(match bare && !(list && value.contains(',')) {
        true => value.to_owned(),
        false => format!("\"{value}\""),
    })
}

/// The values as the file has them.
pub(super) fn written(values: &[String], list: bool) -> Result<String, String> {
    let all: Result<Vec<_>, _> = values.iter().map(|v| quoted(v, list)).collect();
    Ok(all?.join(", "))
}

/// `to` in the place of a value: a blank stands before it, and before the
/// comment behind it.
fn beside(text: &str, value: &Range<usize>, to: &str) -> String {
    let before = if text[..value.start].ends_with('=') {
        " "
    } else {
        ""
    };
    let behind = if text[value.end..].starts_with('#') {
        " "
    } else {
        ""
    };
    format!("{before}{to}{behind}")
}

/// Where a setting stands: its section and its name there.
type Place<'a> = (&'a str, &'a str);

/// The text with the setting changed to the value `to`, as it is written, or
/// with it taken out of use. A new line gets `about` above it.
pub(super) fn changed(
    text: &str,
    (section, name): Place,
    to: Option<&str>,
    about: &str,
) -> Result<String, String> {
    let all = lines(text);
    let here = |l: &&Line| l.section == section;
    let set = |l: &&Line| here(l) && matches!(&l.says, Says::Set(n, _) if n == name);
    let set: Vec<_> = all.iter().filter(set).collect();
    let splice = |at: Range<usize>, with: &str| {
        let mut out = text.to_owned();
        out.replace_range(at, with);
        out
    };
    match (&set[..], to) {
        ([one], Some(to)) => {
            let Says::Set(_, value) = &one.says else {
                return Ok(text.to_owned());
            };
            return Ok(splice(value.clone(), &beside(text, value, to)));
        }
        ([one], None) => {
            let line = &text[one.at.clone()];
            let start = one.at.start + (line.len() - line.trim_start().len());
            return Ok(splice(start..start, "#"));
        }
        ([], None) => return Ok(text.to_owned()),
        ([], Some(_)) => {}
        ([first, second, ..], _) => {
            return Err(format!(
                "{name} stands in the lines {} and {}: take one out",
                first.number, second.number
            ));
        }
    }
    let new = format!("{name} = {}", to.unwrap_or_default());
    let off = |l: &&Line| here(l) && matches!(&l.says, Says::Off(n) if n == name);
    if let Some(off) = all.iter().find(off) {
        // As if its owner took the # away, so that what is behind stays too.
        let hash = off.at.start + text[off.at.clone()].find('#').unwrap_or_default();
        let mut bare = splice(hash..hash + 1, "");
        let on = lines(&bare).into_iter().nth(off.number - 1);
        if let Some(Says::Set(_, value)) = on.map(|line| line.says) {
            let to = beside(&bare, &value, to.unwrap_or_default());
            bare.replace_range(value, &to);
            return Ok(bare);
        }
    }
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut block: String = about.lines().map(|l| format!("# {l}{end}")).collect();
    block += &new;
    // Behind the last line of the section that is not empty.
    let last = all.iter().filter(here).rfind(|l| l.says != Says::Nothing);
    Ok(match last {
        Some(last) => splice(last.at.end..last.at.end, &format!("{end}{end}{block}")),
        None => {
            let mut out = text.to_owned();
            if !out.is_empty() && !out.ends_with('\n') {
                out += end;
            }
            if !out.is_empty() {
                out += end;
            }
            out + &format!("[{section}]{end}{block}{end}")
        }
    })
}
