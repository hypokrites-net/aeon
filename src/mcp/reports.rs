// SPDX-License-Identifier: BSD-3-Clause
//! A1-REPORTS over MCP (T597): the `report` and `report_list` tools and the
//! resources report://NAME/today/json, report://NAME/DATE/json and
//! report://NAME/DATE/html, and report://NAME/today/html (T601). Dated
//! resources are the files `aeon report NAME build` wrote; today/json is
//! computed on each read; today/html is the HTML built for today (Pacific),
//! or -32002 when none is built yet.
//!
//! A built file is read only up to [`MAX_BUILT`] bytes (T1315). A built file
//! that is over that bound, not UTF-8 or not a regular file is its own error
//! naming the report and day (resources: -32603; the tool: `isError`), never
//! "not found" and never a silent recompute. Only a missing file counts as
//! not built.
use super::{INTERNAL_ERROR, INVALID_PARAMS, RESOURCE_NOT_FOUND, Reply};
use crate::report::{self, build};
use chrono::NaiveDate;
use serde_json::{Map, Value, json};
use std::fs;
use std::io::Read;
use std::path::Path;

/// The most bytes one built report file may hold to be served.
pub const MAX_BUILT: u64 = 8 << 20;

/// A built file's text: `Ok(None)` when it does not exist, `Err` when it
/// exists but cannot be served (too large, not UTF-8, not a file, unreadable).
pub fn read_built(path: &Path) -> Result<Option<String>, String> {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if !meta.is_file() {
        return Err("not a regular file".into());
    }
    let over = || format!("over {MAX_BUILT} bytes");
    if meta.len() > MAX_BUILT {
        return Err(over());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(MAX_BUILT + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BUILT {
        return Err(over());
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|e| format!("not UTF-8 ({e})"))
}

/// [`read_built`] of NAME's DATE.EXT, with the error naming the file.
fn built_file(
    root: &Path,
    name: &str,
    date: NaiveDate,
    ext: &str,
) -> Result<Option<String>, String> {
    read_built(&build::file(root, name, date, ext))
        .map_err(|e| format!("built report {name} {date} {ext}: {e}"))
}

fn tool_error(message: String) -> Reply {
    Ok(json!({
        "content": [{"type": "text", "text": json!({"error": message}).to_string()}],
        "isError": true
    }))
}

pub fn list(root: &Path) -> Value {
    let reports: Vec<Value> = report::registry()
        .iter()
        .map(|r| {
            let dates = |ext| -> Vec<String> {
                build::dates(root, r.name(), ext)
                    .iter()
                    .map(|d| d.to_string())
                    .collect()
            };
            json!({"name": r.name(), "about": r.about(),
                   "built": {"json": dates("json"), "html": dates("html")}})
        })
        .collect();
    json!({"reports": reports})
}

pub fn resources(root: &Path) -> Vec<Value> {
    let mut out = Vec::new();
    for r in report::registry().into_iter().filter(|r| !r.needs_args()) {
        let n = r.name();
        out.push(
            json!({"uri": format!("report://{n}/today/json"), "name": format!("{n} today"),
                        "mimeType": "application/json"}),
        );
        if build::file(root, n, today(), "html").is_file() {
            out.push(json!({"uri": format!("report://{n}/today/html"),
                            "name": format!("{n} today html"), "mimeType": "text/html"}));
        }
        for (ext, mime) in [("json", "application/json"), ("html", "text/html")] {
            for d in build::dates(root, n, ext) {
                out.push(json!({"uri": format!("report://{n}/{d}/{ext}"),
                                "name": format!("{n} {d} {ext}"), "mimeType": mime}));
            }
        }
    }
    out
}

fn not_found(uri: &str) -> (i64, String) {
    (RESOURCE_NOT_FOUND, format!("resource not found: {uri}"))
}

/// Today, as the reports count days (Pacific).
fn today() -> NaiveDate {
    crate::brief::pacific(chrono::DateTime::<chrono::Utc>::from(
        std::time::SystemTime::now(),
    ))
}

pub fn read(root: &Path, uri: &str) -> Reply {
    read_on(root, uri, today())
}

/// [`read`] with `today` given.
pub fn read_on(root: &Path, uri: &str, today: NaiveDate) -> Reply {
    let parts: Vec<&str> = uri
        .strip_prefix("report://")
        .map(|r| r.split('/').collect())
        .unwrap_or_default();
    let [name, day, ext] = parts.as_slice() else {
        return Err(not_found(uri));
    };
    let r = report::find(name).ok_or_else(|| not_found(uri))?;
    let mime = match *ext {
        "json" => "application/json",
        "html" => "text/html",
        _ => return Err(not_found(uri)),
    };
    let served = |date: NaiveDate| match built_file(root, name, date, ext) {
        Ok(Some(text)) => Ok(text),
        Ok(None) => Err(not_found(uri)),
        Err(e) => Err((INTERNAL_ERROR, format!("{uri}: {e}"))),
    };
    let text = if *day == "today" && *ext == "html" {
        served(today)?
    } else if *day == "today" {
        r.data(root, None)
            .map_err(|e| (RESOURCE_NOT_FOUND, format!("{uri}: {e}")))?
            .to_string()
    } else {
        let date: NaiveDate = day.parse().map_err(|_| not_found(uri))?;
        served(date)?
    };
    Ok(json!({"contents": [{"uri": uri, "mimeType": mime, "text": text}]}))
}

pub fn tool(root: &Path, args: &Map<String, Value>) -> Reply {
    let bad = |m: String| (INVALID_PARAMS, m);
    let name = args
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("report: missing name".into()))?;
    let r = report::find(name).ok_or_else(|| bad(report::unknown(name)))?;
    let day = match args.get("day").and_then(Value::as_str) {
        None | Some("today") => None,
        Some(d) => Some(
            NaiveDate::parse_from_str(d, "%Y-%m-%d")
                .map_err(|_| bad(format!("report: day {d}: expected YYYY-MM-DD or today")))?,
        ),
    };
    let format = args.get("format").and_then(Value::as_str).unwrap_or("json");
    let built = |date: NaiveDate, ext| built_file(root, name, date, ext);
    let text = match format {
        "json" => match day.map(|d| built(d, "json")).transpose() {
            Err(e) => return tool_error(e),
            Ok(Some(Some(t))) => t.trim_end().to_string(),
            Ok(_) => match r.data(root, day) {
                Ok(v) => v.to_string(),
                Err(e) => return tool_error(e.to_string()),
            },
        },
        "html" => {
            let missing = || {
                bad(format!(
                    "report {name}: no HTML for {}",
                    day.map_or("today".into(), |d| d.to_string())
                ))
            };
            let data = r
                .data(root, day)
                .map_err(|e| bad(format!("report {name}: {e}")))?;
            let date = build::date_of(&data, day);
            match built(date, "html") {
                Err(e) => return tool_error(e),
                Ok(Some(t)) => t,
                Ok(None) => build::html_for(r.as_ref(), root, &data, date)
                    .map_err(bad)?
                    .ok_or_else(missing)?,
            }
        }
        f => return Err(bad(format!("report: format {f}: expected json or html"))),
    };
    Ok(json!({"content": [{"type": "text", "text": text}], "isError": false}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Root(PathBuf);

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    impl Root {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "aeon-mcp-reports-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn write(&self, day: NaiveDate, ext: &str, contents: &str) {
            let path = build::file(&self.0, "hourly", day, ext);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
    }

    #[test]
    fn read_built_distinguishes_empty_missing_invalid_and_at_limit() {
        let root = Root::new("read-built");
        let path = root.0.join("report.json");
        assert_eq!(read_built(&path), Ok(None));
        fs::write(&path, "").unwrap();
        assert_eq!(read_built(&path), Ok(Some(String::new())));
        fs::write(&path, [0xff, b'x']).unwrap();
        assert!(read_built(&path).unwrap_err().starts_with("not UTF-8"));
        assert_eq!(read_built(&root.0), Err("not a regular file".into()));

        assert_eq!(MAX_BUILT, 8_388_608);
        let contents = "éa".repeat(MAX_BUILT as usize / 3) + "yz";
        fs::write(&path, &contents).unwrap();
        assert_eq!(read_built(&path), Ok(Some(contents.clone())));
        fs::write(&path, contents + "x").unwrap();
        assert_eq!(read_built(&path), Err(format!("over {MAX_BUILT} bytes")));
    }

    #[test]
    fn list_and_resources_reflect_built_dates_and_formats() {
        let root = Root::new("inventory");
        let empty = list(&root.0);
        assert_eq!(empty["reports"][0]["name"], "hourly");
        assert_eq!(
            empty["reports"][0]["built"],
            json!({"json": [], "html": []})
        );
        let initial = resources(&root.0);
        assert!(initial.contains(&json!({
            "uri": "report://hourly/today/json", "name": "hourly today",
            "mimeType": "application/json"
        })));
        assert!(initial.iter().all(|r| {
            let uri = r["uri"].as_str().unwrap();
            uri.ends_with("/today/json") && !uri.starts_with("report://agent/")
        }));

        let leap = "2024-02-29".parse().unwrap();
        let later = "2025-01-03".parse().unwrap();
        root.write(later, "json", "{}");
        root.write(leap, "json", "[]");
        root.write(leap, "html", "<p>leap</p>");
        root.write(later, "txt", "ignored");
        let path = build::file(&root.0, "hourly", leap, "json");
        fs::write(path.with_file_name("2023-02-29.json"), "{}").unwrap();

        let populated = list(&root.0);
        assert_eq!(
            populated["reports"][0]["built"],
            json!({
                "json": ["2024-02-29", "2025-01-03"], "html": ["2024-02-29"]
            })
        );
        assert_eq!(populated["reports"][1], empty["reports"][1]);
        let all = resources(&root.0);
        let added: Vec<_> = all.iter().filter(|r| !initial.contains(r)).collect();
        assert_eq!(
            added,
            vec![
                &json!({"uri": "report://hourly/2024-02-29/json",
                    "name": "hourly 2024-02-29 json", "mimeType": "application/json"}),
                &json!({"uri": "report://hourly/2025-01-03/json",
                    "name": "hourly 2025-01-03 json", "mimeType": "application/json"}),
                &json!({"uri": "report://hourly/2024-02-29/html",
                    "name": "hourly 2024-02-29 html", "mimeType": "text/html"}),
            ]
        );
    }

    #[test]
    fn reads_preserve_contents_and_reject_invalid_uris() {
        let root = Root::new("read");
        let leap = "2024-02-29".parse().unwrap();
        root.write(leap, "json", "[7, 19]\n");
        root.write(leap, "html", "");
        root.write(leap, "txt", "built, but no format");
        for (uri, mime, contents) in [
            (
                "report://hourly/2024-02-29/json",
                "application/json",
                "[7, 19]\n",
            ),
            ("report://hourly/today/html", "text/html", ""),
        ] {
            let expected = json!({"contents": [{"uri": uri, "mimeType": mime, "text": contents}]});
            assert_eq!(read_on(&root.0, uri, leap), Ok(expected.clone()));
            if mime == "application/json" {
                assert_eq!(read(&root.0, uri), Ok(expected));
            }
        }
        for uri in [
            "",
            "reports://hourly/2024-02-29/json",
            "report:///today/json",
            "report://missing/today/json",
            "report://hourly/2024-02-29",
            "report://hourly/2024-02-29/json/",
            "report://hourly/2024-02-29/txt",
            "report://hourly/2023-02-29/json",
            "report://hourly/2024-03-01/json",
        ] {
            let expected = Err((RESOURCE_NOT_FOUND, format!("resource not found: {uri}")));
            assert_eq!(read_on(&root.0, uri, leap), expected);
            assert_eq!(read(&root.0, uri), expected);
        }
    }

    #[test]
    fn tool_serves_built_json_and_rejects_invalid_strings() {
        let root = Root::new("tool");
        for (day, contents) in [("2024-02-29", "[7, 19]"), ("2025-01-03", "false")] {
            root.write(day.parse().unwrap(), "json", &format!("{contents}\n"));
            let args = json!({"name": "hourly", "day": day});
            assert_eq!(
                tool(&root.0, args.as_object().unwrap()),
                Ok(json!({
                    "content": [{"type": "text", "text": contents}], "isError": false
                }))
            );
        }
        for args in [
            json!({}),
            json!({"name": ""}),
            json!({"name": "missing"}),
            json!({"name": 7}),
            json!({"name": "hourly", "day": "2023-02-29"}),
            json!({"name": "hourly", "day": ""}),
            json!({"name": "hourly", "format": "txt"}),
            json!({"name": "hourly", "format": ""}),
        ] {
            assert_eq!(
                tool(&root.0, args.as_object().unwrap()).unwrap_err().0,
                INVALID_PARAMS
            );
        }
    }

    /// today/html is offered only once the page for today is built.
    #[test]
    fn todays_page_is_a_resource_once_built() {
        let root = Root::new("today");
        let offered = |root: &Root| {
            resources(&root.0).contains(&json!({"uri": "report://hourly/today/html",
                "name": "hourly today html", "mimeType": "text/html"}))
        };
        assert!(!offered(&root));
        // Tomorrow too, in case midnight passes in between.
        let day = today();
        root.write(day.pred_opt().unwrap(), "html", "old");
        assert!(!offered(&root));
        root.write(day, "html", "page");
        root.write(day.succ_opt().unwrap(), "html", "page");
        assert!(offered(&root));
        let page = read(&root.0, "report://hourly/today/html").unwrap();
        assert_eq!(page["contents"][0]["text"], "page");
    }

    /// A report that cannot be computed says why: the resource is not there,
    /// the tool ran and failed, and there is no page to ask for.
    #[test]
    fn a_report_without_its_data_is_refused_with_the_reason() {
        let root = Root::new("no-data");
        let uri = "report://ledger/today/json";
        let error = read(&root.0, uri).unwrap_err();
        assert_eq!(error.0, RESOURCE_NOT_FOUND);
        assert!(error.1.starts_with(&format!("{uri}: ")), "{error:?}");
        assert!(error.1.contains("ledger build"), "{error:?}");
        let call = |args: Value| tool(&root.0, args.as_object().unwrap());
        let failed = call(json!({"name": "ledger"})).unwrap();
        assert_eq!(failed["isError"], true);
        let text = failed["content"][0]["text"].as_str().unwrap();
        assert!(text.starts_with("{\"error\":"), "{text}");
        assert!(text.contains("ledger build"), "{text}");
        let error = call(json!({"name": "ledger", "format": "html"})).unwrap_err();
        assert_eq!(error.0, INVALID_PARAMS);
        assert!(error.1.starts_with("report ledger: "), "{error:?}");
    }
}
