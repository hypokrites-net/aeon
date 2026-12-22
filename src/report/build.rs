// SPDX-License-Identifier: BSD-3-Clause
//! A1-REPORTS build (T597): `aeon report NAME build [--root DIR] [--day D]`
//! writes ROOT/reports/NAME/DATE.json and, when there is an HTML rendering,
//! ROOT/reports/NAME/DATE.html, each through a temporary file and a rename.
//! The report's own `html()` takes priority. Only if hourly cannot render
//! its document do we fall back to ROOT/reports/DATE.html.

use super::{Report, find, unknown};
use chrono::NaiveDate;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

/// What one build wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Built {
    pub date: NaiveDate,
    pub json: PathBuf,
    pub html: Option<PathBuf>,
}

/// The directory of one report's built files.
pub fn dir(root: &Path, name: &str) -> PathBuf {
    root.join("reports").join(name)
}

/// The built file of NAME for DATE with extension EXT ("json" or "html").
pub fn file(root: &Path, name: &str, date: NaiveDate, ext: &str) -> PathBuf {
    dir(root, name).join(format!("{date}.{ext}"))
}

/// The date a data document is filed under: the asked day, else the
/// document's own date (hourly: cover.date), else today (Pacific).
pub fn date_of(data: &Value, day: Option<NaiveDate>) -> NaiveDate {
    day.or_else(|| {
        [&data["cover"]["date"], &data["date"]]
            .into_iter()
            .find_map(|v| v.as_str()?.parse().ok())
    })
    .unwrap_or_else(|| crate::brief::pacific(std::time::SystemTime::now().into()))
}

/// An HTML rendering made outside Aeon that build may copy.
fn external_html(root: &Path, name: &str, date: NaiveDate) -> Option<PathBuf> {
    let p = match name {
        "hourly" => crate::store::reports(root).join(format!("{date}.html")),
        _ => return None,
    };
    p.is_file().then_some(p)
}

/// The HTML for DATA: the report's html(), else an existing rendering.
pub fn html_for(
    report: &dyn Report,
    root: &Path,
    data: &Value,
    date: NaiveDate,
) -> Result<Option<String>, String> {
    if let Some(h) = report.html(data) {
        return Ok(Some(h));
    }
    match external_html(root, report.name(), date) {
        Some(p) => crate::bounded::read_text(&p, crate::bounded::STATE_MAX)
            .map(Some)
            .map_err(|e| format!("{}: {e}", p.display())),
        None => Ok(None),
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(err)?;
    }
    let tmp = path.with_extension(format!(
        "{}.tmp{}",
        path.extension().and_then(|e| e.to_str()).unwrap_or(""),
        std::process::id()
    ));
    let written = fs::write(&tmp, bytes).and_then(|_| fs::rename(&tmp, path));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written.map_err(err)
}

/// Build NAME for DAY (None: now) under ROOT.
pub fn build(name: &str, root: &Path, day: Option<NaiveDate>) -> Result<Built, String> {
    let report = find(name).ok_or_else(|| unknown(name))?;
    let data = report.data(root, day)?;
    let date = date_of(&data, day);
    let html = html_for(report.as_ref(), root, &data, date)?;
    let json_path = file(root, name, date, "json");
    write_atomic(&json_path, format!("{data}\n").as_bytes())?;
    let html_path = match html {
        Some(h) => {
            let p = file(root, name, date, "html");
            write_atomic(&p, h.as_bytes())?;
            Some(p)
        }
        None => None,
    };
    Ok(Built {
        date,
        json: json_path,
        html: html_path,
    })
}

/// Dates that have a built file with EXT for NAME, oldest first.
pub fn dates(root: &Path, name: &str, ext: &str) -> Vec<NaiveDate> {
    let mut out: Vec<NaiveDate> = fs::read_dir(dir(root, name))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().into_string().ok()?;
            n.strip_suffix(&format!(".{ext}"))?.parse().ok()
        })
        .collect();
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::hourly::Hourly;

    #[test]
    fn hourly_replaces_html_atomically_and_only_falls_back_on_render_failure() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
        let root = std::env::temp_dir().join(format!("aeon-hourly-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(crate::store::reports(&root)).unwrap();
        fs::write(
            crate::store::reports(&root).join("2026-12-17.html"),
            "old brief",
        )
        .unwrap();
        let path = file(&root, "hourly", date, "html");
        fs::create_dir_all(dir(&root, "hourly")).unwrap();
        fs::write(&path, "previous report").unwrap();
        // An in-place write would also change this link to the previous file.
        let previous = root.join("previous.html");
        fs::hard_link(&path, &previous).unwrap();
        let built = build("hourly", &root, Some(date)).unwrap();
        assert_eq!(built.html.as_ref(), Some(&path));
        assert_eq!(fs::read_to_string(previous).unwrap(), "previous report");
        let data = serde_json::from_slice(&fs::read(built.json).unwrap()).unwrap();
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            Hourly.html(&data).unwrap()
        );
        assert_eq!(
            html_for(&Hourly, &root, &Value::Null, date)
                .unwrap()
                .as_deref(),
            Some("old brief")
        );
        fs::remove_dir_all(root).unwrap();
    }
}
