// SPDX-License-Identifier: BSD-3-Clause
//! Check local Markdown links without spawning a renderer or reaching the network.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
};

#[test]
fn relative_links_and_anchors_resolve() {
    let mut errors = Vec::new();
    for (path, source) in super::manual_documents()
        .into_iter()
        .chain(super::documents())
    {
        let prose = without_fences(&source);
        for (offset, destination) in links(&prose) {
            if let Err(error) = check_link(&path, destination) {
                let line = prose[..offset].bytes().filter(|&b| b == b'\n').count() + 1;
                errors.push(format!("{}:{line}: {destination}: {error}", path.display()));
            }
        }
    }
    assert!(
        errors.is_empty(),
        "broken documentation links:\n{}",
        errors.join("\n")
    );
}

#[test]
fn manual_navigation() {
    let docs = super::manual_documents();
    let page = |name| &docs.iter().find(|(p, _)| p == Path::new(name)).unwrap().1;
    let readme = page("README.md");
    assert!(readme.lines().count() <= 200, "README exceeds 200 lines");
    let everyday = readme.split_once("\n## 12 everyday commands\n").unwrap().1;
    assert_eq!(
        everyday
            .lines()
            .take_while(|l| !l.starts_with("## "))
            .filter(|l| l.starts_with("- `aeon "))
            .count(),
        12
    );
    let index = Path::new("docs/manual/README.md");
    let listed: BTreeSet<_> = links(page("docs/manual/README.md"))
        .into_iter()
        .filter_map(|(_, dest)| {
            local_target(index, dest)
                .ok()
                .flatten()
                .map(|(path, _)| path)
        })
        .collect();
    for (path, source) in docs
        .iter()
        .filter(|(path, _)| path.starts_with("docs/manual") && path != index)
    {
        assert!(
            listed.contains(path),
            "{} is missing from the manual index",
            path.display()
        );
        if source.lines().count() > 150 {
            let contents = source
                .split_once("\n## Contents\n")
                .unwrap_or_else(|| panic!("{} has no contents", path.display()))
                .1;
            let list = contents.split("\n## ").next().unwrap();
            assert!(
                links(list).iter().any(|(_, dest)| dest.starts_with('#')),
                "{} has no contents links",
                path.display()
            );
        }
    }
}

// Fence contents aren't Markdown. Keep their line breaks for diagnostics and
// recognise fences indented under a list as well as those at the left margin.
fn without_fences(source: &str) -> String {
    let mut fence = None;
    let mut output = String::new();
    for line in source.lines() {
        let trimmed = line.trim_start();
        let marker = trimmed.as_bytes().first().copied();
        let run = trimmed.bytes().take_while(|b| Some(*b) == marker).count();
        match (fence, marker, run) {
            (None, Some(b'`' | b'~'), 3..) => fence = Some((marker, run)),
            (Some((kind, width)), _, n)
                if kind == marker && n >= width && trimmed[n..].trim().is_empty() =>
            {
                fence = None
            }
            (None, _, _) => output.push_str(line),
            _ => {}
        }
        output.push('\n');
    }
    output
}

// Code spans may themselves contain brackets. Mask them before parsing links
// or their labels, preserving offsets into the original text.
fn mask_code_spans(source: &str) -> String {
    let mut output = source.to_owned();
    let mut offset = 0;
    while let Some(start) = source[offset..].find('`').map(|i| offset + i) {
        let width = source.as_bytes()[start..]
            .iter()
            .take_while(|&&b| b == b'`')
            .count();
        offset = start + width;
        let mut runs = source[offset..].split_inclusive('`').peekable();
        // A run closes only a span opened with the same number of backticks.
        let mut end = offset;
        while let Some(piece) = runs.next() {
            end += piece.len();
            if !piece.ends_with('`') {
                break;
            }
            let mut length = 1;
            while runs.next_if_eq(&"`").is_some() {
                length += 1;
                end += 1;
            }
            if length == width {
                output.replace_range(start..end, &" ".repeat(end - start));
                offset = end;
                break;
            }
        }
    }
    output
}

fn closing(text: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0;
    let mut escaped = false;
    for (offset, ch) in text.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == open {
            depth += 1;
        } else if ch == close {
            if depth == 0 {
                return Some(offset);
            }
            depth -= 1;
        }
    }
    None
}

fn destination(text: &str) -> &str {
    let text = text.trim_start();
    if let Some(angle) = text.strip_prefix('<')
        && let Some((url, _)) = angle.split_once('>')
    {
        return url;
    }
    text.split_whitespace().next().unwrap_or("")
}

fn links(source: &str) -> Vec<(usize, &str)> {
    let masked = mask_code_spans(source);
    let mut found = Vec::new();
    // Inline links and images. Read their text from the masked copy but
    // return the destination from the original.
    for (start, _) in masked.match_indices('[') {
        let rest = &masked[start + 1..];
        if let Some(end) = closing(rest, '[', ']') {
            let next = start + end + 2;
            if let Some(tail) = masked[next..].strip_prefix('(')
                && let Some(end) = closing(tail, '(', ')')
            {
                found.push((start, destination(&source[next + 1..next + 1 + end])));
            }
        }
    }
    // Reference destinations are checked once where they are defined.
    let mut offset = 0;
    for line in masked.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if let Some((label, _)) = trimmed
            .strip_prefix('[')
            .and_then(|line| line.split_once("]:"))
        {
            let start = offset + line.len() - trimmed.len() + label.len() + 3;
            found.push((offset, destination(&source[start..offset + line.len()])));
        }
        offset += line.len();
    }
    for (offset, tag) in html_tags(&masked) {
        let original = &source[offset..offset + tag.len()];
        for name in ["href", "src"] {
            if let Some(target) = attribute(original, name) {
                found.push((offset, target));
            }
        }
    }
    found
}

fn html_tags(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.match_indices('<').filter_map(|(offset, _)| {
        let tail = &text[offset + 1..];
        let end = tail.find('>')?;
        let tag = &tail[..end];
        tag.split_once(char::is_whitespace)
            .filter(|(name, _)| name.chars().all(|c| c.is_ascii_alphabetic()))?;
        Some((offset + 1, tag))
    })
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    tag.match_indices(name).find_map(|(offset, _)| {
        if !tag[..offset].ends_with(char::is_whitespace) {
            return None;
        }
        let value = tag[offset + name.len()..]
            .trim_start()
            .strip_prefix('=')?
            .trim_start();
        match value.as_bytes().first()? {
            b'"' | b'\'' => value[1..]
                .split_once(value.as_bytes()[0] as char)
                .map(|(attr, _)| attr),
            _ => value.split_whitespace().next(),
        }
    })
}

fn decoded(text: &str) -> Result<String, String> {
    let mut bytes = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let b = text.as_bytes()[i];
        if b == b'%' {
            let escape = text.get(i + 1..i + 3).ok_or("incomplete URL escape")?;
            bytes.push(u8::from_str_radix(escape, 16).map_err(|_| "invalid URL escape")?);
            i += 3;
        } else {
            bytes.push(b);
            i += 1;
        }
    }
    String::from_utf8(bytes).map_err(|_| "URL is not UTF-8".into())
}

fn local_target(from: &Path, dest: &str) -> Result<Option<(PathBuf, String)>, String> {
    if dest.starts_with("//")
        || dest.split_once(':').is_some_and(|(scheme, rest)| {
            scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
                && !(scheme.len() == 1 && rest.starts_with(['/', '\\']))
        })
    {
        return Ok(None);
    }
    let (file, anchor) = dest.split_once('#').unwrap_or((dest, ""));
    let file = decoded(file.split_once('?').map_or(file, |(path, _)| path))?;
    let anchor = decoded(anchor)?;
    if file.is_empty() {
        return Ok(Some((from.to_owned(), anchor)));
    }
    let mut target = from.parent().unwrap().to_owned();
    for part in Path::new(&file).components() {
        match part {
            Component::Normal(name) => target.push(name),
            Component::CurDir => {}
            Component::ParentDir if target.pop() => {}
            _ => return Err("path leaves the repository".into()),
        }
    }
    Ok(Some((target, anchor)))
}

fn check_link(from: &Path, dest: &str) -> Result<(), String> {
    let Some((mut path, fragment)) = local_target(from, dest)? else {
        return Ok(());
    };
    if path.starts_with("docs/proposals") {
        return Err("proposals are outside the manual".into());
    }
    // Read actual directory entries so incorrect case fails on Windows too.
    let mut directory = PathBuf::from(".");
    for name in path.iter() {
        let exists = fs::read_dir(&directory)
            .map_err(|e| e.to_string())?
            .any(|entry| entry.is_ok_and(|entry| entry.file_name() == name));
        if !exists {
            return Err(format!("{} does not exist", path.display()));
        }
        directory.push(name);
    }
    if fragment.is_empty() {
        return Ok(());
    }
    if directory.is_dir() {
        path.push("README.md");
    }
    let target = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !anchors(&target).contains(&fragment) {
        return Err(format!("no anchor #{fragment} in {}", path.display()));
    }
    Ok(())
}

fn anchors(source: &str) -> BTreeSet<String> {
    let prose = without_fences(source);
    let mut generated = BTreeSet::new();
    let mut next_suffix = BTreeMap::new();
    let mut previous = "";
    for line in prose.lines() {
        let line = line.trim();
        let marks = line.bytes().take_while(|&b| b == b'#').count();
        let title = if (1..=6).contains(&marks) && line[marks..].starts_with(char::is_whitespace) {
            line[marks..].trim().trim_end_matches('#').trim_end()
        } else if !line.is_empty()
            && (line.bytes().all(|b| b == b'=') || line.bytes().all(|b| b == b'-'))
        {
            previous
        } else {
            ""
        };
        previous = line;
        if title.is_empty() {
            continue;
        }
        let slug: String = title
            .chars()
            .flat_map(char::to_lowercase)
            .filter_map(|ch| match ch {
                ' ' => Some('-'),
                '-' | '_' => Some(ch),
                _ => ch.is_alphanumeric().then_some(ch),
            })
            .collect();
        if !generated.insert(slug.clone()) {
            let number = next_suffix.entry(slug.clone()).or_insert(1);
            while !generated.insert(format!("{slug}-{number}")) {
                *number += 1;
            }
            *number += 1;
        }
    }
    let html = mask_code_spans(&prose);
    generated.extend(html_tags(&html).flat_map(|(_, tag)| {
        ["id", "name"]
            .into_iter()
            .filter_map(move |name| attribute(tag, name).map(str::to_owned))
    }));
    generated
}

#[test]
fn checks_real_targets_and_rendered_headings() {
    let from = Path::new("docs/manual/README.md");
    assert!(check_link(from, "../../README.md#first-steps").is_ok());
    assert!(check_link(from, "../../README.md#%66irst-steps").is_ok());
    assert!(check_link(from, "../../README.md#missing").is_err());
    assert!(check_link(from, "../../readme.md#first-steps").is_err());
    assert!(check_link(from, "../../../README.md").is_err());
    let source = "# A `command --flag [ARG]`\n# A `command --flag [ARG]`\n\nTitle\n-----\n\n<a id=\"explicit\"></a>\n\n```text\n# Example only\n```\n";
    assert_eq!(
        anchors(source),
        [
            "a-command---flag-arg",
            "a-command---flag-arg-1",
            "explicit",
            "title"
        ]
        .map(str::to_owned)
        .into()
    );
}

#[test]
fn finds_destinations_outside_code() {
    let text = "[`x [opt]`](one.md#a) ![diagram](<two (b).svg> \"the title\")\n\
        [multiline label\ncontinued](three.md) [label][ref]\n\n\
        [ref]: four.md \"title\"\n<a href='five.md'>link</a>\n\
        `[code](ignored.md)`\n  ~~~sh\n[example](ignored.md)\n  ~~~\n";
    assert_eq!(
        links(&without_fences(text))
            .into_iter()
            .map(|(_, dest)| dest)
            .collect::<Vec<_>>(),
        ["one.md#a", "two (b).svg", "three.md", "four.md", "five.md"]
    );
}
