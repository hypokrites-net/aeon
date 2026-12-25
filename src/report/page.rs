// SPDX-License-Identifier: BSD-3-Clause
//! What the pages of the reports have in common. None has a script.
use serde_json::Value;

/// A page up to its body.
pub(super) fn head(title: &str) -> String {
    format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{}</title></head><body>",
        esc(title)
    )
}

pub(super) fn esc(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub(super) fn cell(v: &Value) -> String {
    match v {
        Value::Null => "&ndash;".into(),
        Value::Number(n) => match n.as_f64() {
            Some(x) if x.fract() != 0.0 => format!("{x:.2}"),
            _ => n.to_string(),
        },
        Value::String(s) => esc(s),
        other => esc(&other.to_string()),
    }
}

pub(super) fn table<'a>(rows: impl IntoIterator<Item = &'a Value>, cols: &[&str]) -> String {
    let mut h = String::from("<table><tr>");
    for c in cols {
        h += &format!("<th>{c}</th>");
    }
    h += "</tr>";
    for r in rows {
        h += "<tr>";
        for c in cols {
            h += &format!("<td>{}</td>", cell(&r[*c]));
        }
        h += "</tr>";
    }
    h + "</table>"
}

/// The rows of a section.
pub(super) fn rows(section: &Value) -> impl Iterator<Item = &Value> {
    section["rows"].as_array().into_iter().flatten()
}
