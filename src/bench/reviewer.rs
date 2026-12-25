// SPDX-License-Identifier: BSD-3-Clause
//! Review submissions are data. No compiler, visible test or agent code runs here.
use super::{Value, invalid, io, json};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::num::NonZeroU32;

pub(super) const FILE: &str = "findings.json";

pub(crate) fn supports(role: &str) -> bool {
    matches!(role, "reviewer" | "ui-docs")
}

pub(super) fn prompt(role: &str, task: &Value) -> io::Result<String> {
    let spec = task["task"].as_str().ok_or_else(invalid)?;
    if role == "ui-docs" {
        return docs_prompt(task, spec);
    }
    let diff = task["diff"].as_str().ok_or_else(invalid)?;
    Ok(format!(
        "Review all files in this unified diff against the requirement below. \
         Use the supplied context. Report only defects introduced by the change. \
         Write only {FILE}, a JSON array of objects with fields \"file\" (new path without b/), \
         \"line\" (one-based added line in that file, using its hunk header), and \"kind\" \
         (bounds for invalid access, error_handling for failure paths, security for trust violations, \
         concurrency for synchronization, resource_leak for missing cleanup, tests for incorrect or \
         missing coverage, logic otherwise). Cite missing coverage at the changed test or case list \
         that should include it. Use [] for a clean diff. \
         Do not fix the code or add files.\n\n{spec}\n\n{diff}"
    ))
}

fn display_page(prompt: &mut String, file: &str, page: &str) {
    writeln!(prompt, "\n{file}").unwrap();
    for (i, line) in page.lines().enumerate() {
        writeln!(prompt, "{} | {line}", i + 1).unwrap();
    }
}

fn docs_prompt(task: &Value, spec: &str) -> io::Result<String> {
    let mut prompt = if let Some(outputs) = task.get("outputs") {
        format!(
            "Write only {FILE}, a JSON object mapping each of these filenames to its complete \
             page as a string: {outputs}. Do not create the pages on disk. Use only the supplied \
             material. Omit line numbers. Include only the requested content and markup, \
             in order, with exact spelling and punctuation. Preserve everything else in any \
             supplied output page. Use HTML fragments with lowercase tags, quoted values and \
             bare boolean attributes. Attribute order and indentation are flexible. Use flush-left \
             Markdown with # headings, one item per line, - for bullets, and outer pipes \
             and --- separator cells for tables.\n\n{spec}\n\nInputs\n"
        )
    } else {
        audit_prompt(task, spec)?
    };
    if let Some(sources) = task.get("sources") {
        for (name, page) in sources.as_object().ok_or_else(invalid)? {
            display_page(&mut prompt, name, page.as_str().ok_or_else(invalid)?);
        }
    }
    Ok(prompt)
}

fn audit_prompt(task: &Value, spec: &str) -> io::Result<String> {
    let file = task["file"].as_str().ok_or_else(invalid)?;
    let page = task["page"].as_str().ok_or_else(invalid)?;
    let checklist = task["checklist"].as_array().ok_or_else(invalid)?;
    let mut prompt = format!(
        "Check all supplied files against only the checklist below. Use the supplied text only. \
         Do not open links or edit the pages. Write only {FILE}, a JSON array of \
         objects with \"file\" (displayed filename), \"line\" (one-based integer within that file) \
         and \"kind\" (the checklist key before the colon). Report each violation once \
         at the offending line. For a missing section report the heading it should follow. \
         Use [] if all checks pass.\n\n{spec}\n\nChecklist\n"
    );
    for item in checklist {
        writeln!(prompt, "- {}", item.as_str().ok_or_else(invalid)?).unwrap();
    }
    display_page(&mut prompt, file, page);
    Ok(prompt)
}

pub(super) fn schema(task: &Value) -> String {
    let check = if let Some(outputs) = task.get("outputs") {
        format!(
            "assert isinstance(rows, dict) and sorted(rows) == sorted({outputs})\n\
                 assert all(isinstance(page, str) and page.strip() for page in rows.values())"
        )
    } else {
        r#"assert isinstance(rows, list)
assert all(isinstance(r["file"], str) and isinstance(r["kind"], str) and isinstance(r["line"], int) and r["line"] > 0 for r in rows)"#.to_owned()
    };
    format!("import json\nrows = json.load(open(\"{FILE}\"))\n{check}")
}

// The publishing contract uses a small HTML fragment grammar, with no
// scripts, comments or raw angle brackets in text or attribute values.
// Compare attributes on their own element, never as page-wide substrings.
#[derive(PartialEq)]
struct Element<'a> {
    tag: &'a str,
    attrs: BTreeMap<&'a str, Option<&'a str>>,
    following_text: &'a str,
}

fn element(fragment: &str) -> Option<Element<'_>> {
    let (head, text) = fragment.split_once('>')?;
    let (tag, mut rest) = head.split_at(head.find(char::is_whitespace).unwrap_or(head.len()));
    let mut attrs = BTreeMap::new();
    while !rest.trim_start().is_empty() {
        if !rest.starts_with(char::is_whitespace) {
            return None;
        }
        rest = rest.trim_start();
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or(rest.len());
        let name = &rest[..end];
        rest = &rest[end..];
        let mut value = None;
        if let Some(rhs) = rest.trim_start().strip_prefix('=') {
            let rhs = rhs.trim_start();
            let quote = rhs.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            let (v, tail) = rhs[1..].split_once(quote)?;
            value = Some(v);
            rest = tail;
        }
        if name.is_empty() || attrs.insert(name, value).is_some() {
            return None;
        }
    }
    Some(Element {
        tag,
        attrs,
        following_text: text.trim(),
    })
}

fn markdown(page: &str) -> impl Iterator<Item = String> {
    // A blank line between rows breaks a table. Other blocks allow spacing.
    let mut in_table = false;
    let mut blank = false;
    page.lines().map(str::trim_end).filter_map(move |line| {
        if line.is_empty() {
            blank = true;
            return None;
        }
        let row = line.starts_with('|') && line.ends_with('|');
        let split = in_table && blank && row;
        in_table = row;
        blank = false;
        if row {
            let cells = line.split('|').map(str::trim).collect::<Vec<_>>().join("|");
            Some(if split { format!("\n{cells}") } else { cells })
        } else {
            Some(line.to_owned())
        }
    })
}

fn same_page(name: &str, expected: &str, submitted: &str) -> bool {
    if name.ends_with(".md") {
        return markdown(expected).eq(markdown(submitted));
    }
    let (Some(expected), Some(submitted)) = (
        expected.trim_start().strip_prefix('<'),
        submitted.trim_start().strip_prefix('<'),
    ) else {
        return false;
    };
    let mut actual = submitted.split('<');
    expected
        .split('<')
        .all(|part| element(part).is_some_and(|e| actual.next().and_then(element) == Some(e)))
        && actual.next().is_none()
}

fn grade_pages(task: &Value, text: &str) -> io::Result<Value> {
    let expected = task["answer"].as_object().ok_or_else(invalid)?;
    let planted = expected.len() as u64;
    let Ok(pages) = serde_json::from_str::<BTreeMap<String, String>>(text) else {
        return Ok(metrics(planted, 0, 0, 1));
    };
    let mut matched = 0;
    for (name, page) in expected {
        let reference = page
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(invalid)?;
        if pages
            .get(name)
            .is_some_and(|s| same_page(name, reference, s))
        {
            matched += 1;
        }
    }
    Ok(metrics(planted, matched, pages.len() as u64 - matched, 0))
}

#[derive(Deserialize, Eq, Ord, PartialEq, PartialOrd)]
struct Finding {
    file: String,
    kind: String,
    line: NonZeroU32,
}

fn submission(text: &str) -> Option<Vec<Finding>> {
    // Serde also accepts positional arrays for structs. Require named fields.
    let rows: Vec<Value> = serde_json::from_str(text).ok()?;
    rows.into_iter()
        .map(|v| {
            v.as_object()?;
            serde_json::from_value(v).ok()
        })
        .collect()
}

fn metrics(planted: u64, matched: u64, false_alarms: u64, invalid: u64) -> Value {
    let reported = matched + false_alarms;
    let recall = if planted == 0 {
        1.0
    } else {
        matched as f64 / planted as f64
    };
    let precision = if reported == 0 {
        if planted == 0 && invalid == 0 {
            1.0
        } else {
            0.0
        }
    } else {
        matched as f64 / reported as f64
    };
    json!({"planted":planted, "matched":matched, "false_alarms":false_alarms,
           "invalid":invalid, "recall":recall, "precision":precision})
}

pub(super) fn grade(task: &Value, text: &str) -> io::Result<Value> {
    if task.get("outputs").is_some() {
        return grade_pages(task, text);
    }
    let mut defects: Vec<Finding> = serde_json::from_value(task["defects"].clone())?;
    let planted = defects.len() as u64;
    let Some(mut findings) = submission(text) else {
        // An empty or malformed submission must never pass a clean task.
        return Ok(metrics(planted, 0, 0, 1));
    };
    // Within each file and kind, pair the earliest compatible lines first.
    // All windows have equal width, so this maximizes one-to-one matches even
    // when windows overlap and the agent reports findings out of order.
    defects.sort_unstable();
    let reported = findings.len() as u64;
    findings.sort_unstable();
    // A duplicate is still a report, but cannot claim a second nearby defect.
    findings.dedup();
    let mut remaining = defects.iter().peekable();
    let mut matched = 0;
    for f in &findings {
        while let Some(d) = remaining.peek() {
            if d.file == f.file && d.kind == f.kind && d.line.get().abs_diff(f.line.get()) <= 3 {
                matched += 1;
                remaining.next();
                break;
            }
            if *d > f {
                break;
            }
            remaining.next();
        }
    }
    Ok(metrics(planted, matched, reported - matched, 0))
}

pub(super) fn passes(score: &Value) -> bool {
    score["invalid"] == 0 && score["matched"] == score["planted"] && score["false_alarms"] == 0
}

/// Micro-average over judged attempts, including misses in malformed submissions.
pub(crate) fn summary(rows: &[Value]) -> Value {
    let mut counts = [0_u64; 4];
    let mut judged = false;
    for row in rows.iter().filter(|r| r["harness"].is_null()) {
        judged = true;
        for (n, key) in counts
            .iter_mut()
            .zip(["planted", "matched", "false_alarms", "invalid"])
        {
            let Some(value) = row["review"][key].as_u64().filter(|v| *v <= 1_048_576) else {
                return Value::Null;
            };
            *n += value;
        }
    }
    let [planted, matched, alarms, invalid] = counts;
    if judged {
        metrics(planted, matched, alarms, invalid)
    } else {
        Value::Null
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docs_match_markup_in_context_and_require_exact_file_set() {
        let html = "<label for=\"n\">Seats</label><input id=\"n\" required>";
        let md = "# Seats\n| Row | Count |\n| --- | --- |\n| A | 5 |";
        let task = json!({"outputs":["a.html","b.md"],"answer":{"a.html":html,"b.md":md}});
        let check = |pages: Value| passes(&grade(&task, &pages.to_string()).unwrap());
        assert!(check(json!({
            "a.html":"<label for='n'>Seats</label>\n  <input required id='n'>",
            "b.md":"# Seats\n\n|Row|Count|\n|---|---|\n| A  |5|"
        })));
        assert!(!check(json!({"a.html":html,"b.md":md,"c.md":md})));
        for bad in [
            "<label for='n' required>Seats</label><input id='n'>",
            "<label for='n'>Seats</label><input id='x' id='n' required>",
            "<label for='n'>Seats</label><input id='n'required>",
            "<label for='n'>Seats</label><input id='n' required><!--extra-->",
        ] {
            assert!(!check(json!({"a.html":bad,"b.md":md})), "{bad}");
        }
        for bad in [
            md.replace("| A | 5 |", "| 5 | A |"),
            md.replace("\n| A", "\n\n| A"),
            md.replace("# Seats", "## Seats"),
        ] {
            assert!(!check(json!({"a.html":html,"b.md":bad})));
        }
    }

    #[test]
    fn parses_accepted_rejected_malformed_and_missing_findings() {
        let task = json!({"defects":[{"file":"src/lib.rs","kind":"logic","line":7}]});
        let accepted = grade(&task, r#"[{"file":"src/lib.rs","kind":"logic","line":7}]"#).unwrap();
        assert!(passes(&accepted));
        let rejected = grade(&task, "[]").unwrap();
        assert!(!passes(&rejected));
        for bad in ["not json", "{}", ""] {
            let score = grade(&task, bad).unwrap();
            assert_eq!(score["invalid"], 1, "{bad:?}");
            assert!(!passes(&score));
        }
    }
}
