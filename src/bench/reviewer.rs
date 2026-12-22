// SPDX-License-Identifier: BSD-3-Clause
//! Review submissions are data. No compiler, visible test or agent code runs here.
use super::{Value, invalid, io, json};
use serde::Deserialize;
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
        "Review this diff against the requirement below. Report only defects introduced by the change. \
         Write only {FILE}, a JSON array of objects with fields \"file\" (new path without b/), \
         \"line\" (positive integer in the new file, using the hunk header), and \"kind\" \
         (logic, bounds, error_handling, or security). Use [] for a clean diff. \
         Do not fix the code or add files.\n\n{spec}\n\n{diff}"
    ))
}

fn docs_prompt(task: &Value, spec: &str) -> io::Result<String> {
    use std::fmt::Write;

    let file = task["file"].as_str().ok_or_else(invalid)?;
    let page = task["page"].as_str().ok_or_else(invalid)?;
    let checklist = task["checklist"].as_array().ok_or_else(invalid)?;
    let mut prompt = format!(
        "Check {file} against only the checklist below. Use the supplied text only. \
         Do not open links or edit the page. Write only {FILE}, a JSON array of \
         objects with \"file\" (\"{file}\"), \"line\" (one-based integer from the page) \
         and \"kind\" (the checklist key before the colon). Report each violation once \
         at the offending line. For a missing section report the heading it should follow. \
         Use [] if all checks pass.\n\n{spec}\n\nChecklist\n"
    );
    for item in checklist {
        writeln!(prompt, "- {}", item.as_str().ok_or_else(invalid)?).unwrap();
    }
    writeln!(prompt, "\n{file}").unwrap();
    for (i, line) in page.lines().enumerate() {
        writeln!(prompt, "{} | {line}", i + 1).unwrap();
    }
    Ok(prompt)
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
