// SPDX-License-Identifier: BSD-3-Clause
//! Attempt-level diagnostics. Include spoiled and partial trials, which the
//! pass-rate report intentionally excludes. Never score or re-run a task.
use super::{invalid, stored};
use crate::ledger;
use crate::profile::wilson;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    fs,
    io::{self, Read},
    path::Path,
};

type Kind = &'static str;
type Feature = (&'static str, String);

fn field<'a>(rows: &[&'a Value], key: &str) -> Option<&'a str> {
    rows.iter()
        .find_map(|row| row[key].as_str().map(str::trim).filter(|s| !s.is_empty()))
}

fn label(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(160).collect()
}

fn named_kind(raw: &str) -> Option<Kind> {
    let name = raw.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    Some(match name.as_str() {
        "cli" | "cli_error" | "launch" | "browser" | "tui" | "failed_crash" | "setup"
        | "permission" => "cli",
        "provider" | "provider_error" | "429" | "http_429" | "rate_limit" | "limit"
        | "blocked_provider" => "provider",
        "timeout" | "timed_out" | "stall" | "stalled" | "failed_timeout" => "timeout",
        "edit_format" | "edit_format_error" => "edit_format",
        "grader" | "grader_failed" => "grader",
        "test_cmd" | "test_command" | "test_command_failed" | "failed_tests" => "test_cmd",
        "empty_diff" | "diff_is_empty" | "no_op" | "no_change" | "failed_empty" => "empty_diff",
        "undo_survived" | "undo_check_survivor" | "undo_check_missed" | "partial_undo" => {
            "undo_survived"
        }
        _ if super::provider_error_text(raw) => "provider",
        _ => return None,
    })
}

fn survivor(row: &Value) -> bool {
    row["undo_survived"] == true
        || row["undo_survived"].as_u64().is_some_and(|n| n > 0)
        || row["failure_kind"].as_str().and_then(named_kind) == Some("undo_survived")
        || row["undo"] == "missed"
        || row["smf"]["undo"] == "missed"
}

// A kind is a single attribution. Explicit diagnoses outrank incidental
// symptoms (a CLI exit or an unchanged file after a provider failure).
fn cause(rows: &[&Value]) -> Option<Kind> {
    for key in [
        "failure_kind",
        "failure",
        "harness",
        "reason",
        "finish_reason",
        "signature",
    ] {
        for row in rows {
            if let Some(kind) = row[key].as_str().and_then(named_kind) {
                return Some(kind);
            }
        }
    }
    for row in rows {
        if let Some(kind) = row["smf"]["status"].as_str().and_then(named_kind) {
            return Some(kind);
        }
        if let Some(kind) = row["reasons"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find_map(named_kind)
        {
            return Some(kind);
        }
    }
    let a = rows[0];
    let exit = a["exit"].as_i64();
    if a["status_code"] == 429
        || a["rate_limits"].as_u64().is_some_and(|n| n > 0)
        || (matches!(exit, Some(3 | 4)) && a["agent"].as_str().is_some_and(|s| s.ends_with("-OR")))
    {
        Some("provider")
    } else if a["timeout"] == true || a["stall"] == true || exit == Some(124) {
        Some("timeout")
    } else if a["edit_format_error"] == true {
        Some("edit_format")
    } else if a["empty_diff"] == true || exit == Some(5) {
        Some("empty_diff")
    } else {
        rows.iter()
            .find_map(|row| row["cause"].as_str().and_then(named_kind))
    }
}

fn bench_failure(a: &Value) -> io::Result<Option<Kind>> {
    if survivor(a) {
        return Ok(Some("undo_survived"));
    }
    if a["pass"] == true && a["test_only"] != true && a["harness"].is_null() {
        return Ok(None);
    }
    let kind = cause(&[a]);
    if !a["pass"].is_boolean() && kind.is_none() && field(&[a], "failure_kind").is_none() {
        return Err(invalid());
    }
    // For a normal judged submission, the grader returned false. Older
    // records without grading evidence must remain diagnosable as unknown.
    let judged = a.get("harness") == Some(&Value::Null)
        && a["outside_scope"] == false
        && a["test_only"] == false
        && a["failure_kind"].is_null();
    Ok(Some(kind.unwrap_or(if judged {
        "grader"
    } else {
        "unknown"
    })))
}

fn ledger_failure(run: &Value) -> Option<Kind> {
    let end = &run["end"];
    let verdict = &run["verdict"];
    let outcome = &run["outcome"];
    let rows = [end, outcome, verdict, &run["note"]];
    if rows.iter().any(|row| survivor(row)) {
        return Some("undo_survived");
    }
    let failed = end["exit"].as_i64().is_some_and(|n| n != 0)
        || end["exit"] == "failed"
        || end["footer_exit"] == "failed"
        || end["pass"] == false
        || end["test_only"] == true
        || end["harness"].is_string()
        || field(&rows, "failure_kind").is_some()
        || end["failure"].is_string()
        // A CLI may exit with 0 and have done nothing.
        || end["cause"].as_str().is_some_and(|c| !matches!(c, "ok" | "unknown"))
        || end["timeout"] == true
        || end["empty_diff"] == true
        || matches!(end["result"].as_str(), Some("failed" | "stopped"))
        || end["smf"]["status"]
            .as_str()
            .is_some_and(|s| !s.starts_with("done "))
        || matches!(verdict["verdict"].as_str(), Some("partial" | "not_done"))
        || matches!(
            verdict["outcome"].as_str(),
            Some("failed" | "blocked" | "partial" | "no-op")
        )
        || verdict["check"] == "fail"
        || matches!(
            outcome["result"].as_str(),
            Some("dropped" | "superseded" | "failed")
        );
    if !failed {
        return None;
    }
    Some(cause(&rows).unwrap_or_else(|| {
        if verdict["outcome"] == "no-op" {
            "empty_diff"
        } else if verdict["check"] == "fail" {
            "test_cmd"
        } else {
            "unknown"
        }
    }))
}

// A sweep's template id also travels to dispatch in template_version.
// Keep the test toggle with the type, independent of the token budget.
fn features(rows: &[&Value], bench: bool) -> BTreeSet<Feature> {
    let get = |key| field(rows, key);
    let mut set = BTreeSet::new();
    let role = match get("role") {
        Some(s) => crate::profile::runs::role(s),
        None if bench => "coder",
        None => "unknown",
    };
    set.insert(("role", label(role)));
    set.insert(("model", label(get("model").unwrap_or("unknown"))));
    let sweep = rows
        .iter()
        .find_map(|r| r.get("prompt_sweep").filter(|v| v.is_object()))
        .unwrap_or(&Value::Null);
    let template = get("prompt_type")
        .or_else(|| get("template"))
        .or_else(|| get("template_version"))
        .unwrap_or(if bench && role == "coder" {
            "T1-v1"
        } else {
            "unknown"
        });
    let encoded = template
        .strip_prefix("sweep-")
        .and_then(|s| s.rsplit_once('-'))
        .filter(|(_, size)| size.parse::<u64>().is_ok());
    let style = match (sweep["template"].as_str(), sweep["visible_test"].as_bool()) {
        (Some(name), Some(test)) => {
            format!("{}-{}", label(name), if test { "test" } else { "no-test" })
        }
        (Some(name), None) => label(name),
        _ => label(encoded.map_or(template, |(name, _)| name)),
    };
    let size = sweep["size"]
        .as_u64()
        .map(|n| n.to_string())
        .or_else(|| encoded.map(|(_, size)| size.to_owned()))
        .or_else(|| {
            rows.iter()
                .find_map(|r| r["prompt_size"].as_u64().map(|n| n.to_string()))
        })
        .or_else(|| get("prompt_size").map(label))
        .or_else(|| {
            rows.iter()
                .find_map(|r| r["prompt_bytes"].as_u64())
                .map(|bytes| {
                    match bytes.div_ceil(3) {
                        ..=2000 => "~<=2k",
                        2001..=8000 => "~2k-8k",
                        8001..=32000 => "~8k-32k",
                        _ => "~>32k",
                    }
                    .into()
                })
        })
        .unwrap_or_else(|| "unknown".into());
    set.insert(("prompt_type", style));
    set.insert(("prompt_size", size));

    let mut tags = crate::profile::tag_skills(
        &format!(
            "{} {}",
            get("task").unwrap_or(""),
            get("branch").unwrap_or("")
        ),
        &[],
    );
    for key in ["language", "skill", "size"] {
        if let Some(s) = get(key) {
            let name = if key == "language" { "lang" } else { key };
            tags.insert(format!("{name}:{}", label(s)));
        }
    }
    if let Some(class) = get("prompt_class") {
        tags.extend(class.split('/').filter(|s| !s.is_empty()).map(label));
    }
    for row in rows {
        for key in ["tags", "task_tags"] {
            match &row[key] {
                Value::Array(v) => tags.extend(v.iter().filter_map(Value::as_str).map(label)),
                Value::Object(v) => tags.extend(v.values().filter_map(Value::as_str).map(label)),
                Value::String(s) => {
                    tags.insert(label(s));
                }
                _ => {}
            }
        }
    }
    set.extend(tags.into_iter().map(|tag| ("tag", tag)));
    set
}

#[derive(Default)]
struct Counts {
    attempts: u64,
    failures: BTreeMap<Kind, u64>,
}

impl Counts {
    fn add(&mut self, cause: Option<Kind>) {
        self.attempts += 1;
        if let Some(kind) = cause {
            *self.failures.entry(kind).or_default() += 1;
        }
    }
}

#[derive(Default)]
struct Totals {
    all: Counts,
    by_feature: BTreeMap<Feature, Counts>,
    seen: BTreeSet<String>,
    unknown: Vec<Unknown>,
    left: crate::strike::Left,
}

#[derive(Serialize)]
struct Unknown {
    source: &'static str,
    run_id: String,
    task: String,
    model: String,
}

#[derive(Serialize)]
struct Rate {
    failures: u64,
    attempts: u64,
    rate: f64,
    ci95: [f64; 2],
}

impl Rate {
    fn new(failures: u64, attempts: u64) -> Self {
        Self {
            failures,
            attempts,
            rate: failures as f64 / attempts as f64,
            ci95: wilson(failures, attempts).into(),
        }
    }

    fn text(&self) -> String {
        format!(
            "{:>12}  {:>6.2}%  [{:>6.2}, {:>6.2}]%",
            format!("{}/{}", self.failures, self.attempts),
            self.rate * 100.,
            self.ci95[0] * 100.,
            self.ci95[1] * 100.
        )
    }
}

#[derive(Serialize)]
struct Association<'a> {
    feature: &'a str,
    value: &'a str,
    #[serde(flatten)]
    stats: Rate,
    lift: f64,
}

impl Totals {
    fn observe(&mut self, rows: &[&Value], bench: bool, id: &str, failure: Option<Kind>) {
        self.all.add(failure);
        for feature in features(rows, bench) {
            self.by_feature.entry(feature).or_default().add(failure);
        }
        if failure == Some("unknown") {
            self.unknown.push(Unknown {
                source: if bench { "bench" } else { "ledger" },
                run_id: label(id),
                task: label(field(rows, "task").unwrap_or("unknown")),
                model: label(field(rows, "model").unwrap_or("unknown")),
            });
        }
    }

    fn render(&self, json: bool) -> Value {
        let mut groups = vec![];
        let failures = self.all.failures.values().sum::<u64>();
        let mut text = format!("Attempts  {}    Failures  {failures}", self.all.attempts);
        for (&kind, &count) in &self.all.failures {
            let base = Rate::new(count, self.all.attempts);
            // Measured numbers only, in feature/value (name) order: no ranking.
            let rows: Vec<_> = self
                .by_feature
                .iter()
                .filter_map(|((feature, value), counts)| {
                    let stats = Rate::new(*counts.failures.get(kind)?, counts.attempts);
                    Some(Association {
                        feature,
                        value,
                        lift: stats.rate / base.rate,
                        stats,
                    })
                })
                .collect();
            if json {
                groups.push(json!({"kind":kind, "base":base, "features":rows}));
            } else {
                write!(
                    text,
                    "\n\n{kind}  base {}\n   lift  failed/total     rate              95% CI  feature",
                    base.text().trim_start()
                )
                .unwrap();
                for row in rows {
                    write!(
                        text,
                        "\n{:>6.2}x  {}  {}={}",
                        row.lift,
                        row.stats.text(),
                        row.feature,
                        row.value
                    )
                    .unwrap();
                }
            }
        }
        if json {
            let mut doc = json!({"attempts":self.all.attempts, "failures":failures,
                "kinds":groups, "unknown":self.unknown});
            self.left.note(&mut doc);
            return doc;
        }
        if let Some(line) = crate::strike::line(&self.left.json()) {
            write!(text, "\n{line}").unwrap();
        }
        for row in &self.unknown {
            write!(
                text,
                "\nunknown  {}  {}  {}  {}",
                row.source, row.run_id, row.task, row.model
            )
            .unwrap();
        }
        Value::String(text)
    }
}

fn read_bench(root: &Path, totals: &mut Totals) -> io::Result<()> {
    let strikes = crate::strike::Strikes::load(crate::strike::state_of(root))?;
    let mut paths = BTreeSet::new();
    for dir in [
        root.to_owned(),
        crate::store::bench(root),
        crate::store::calibration(root),
    ] {
        if !dir.try_exists()? {
            continue;
        }
        if dir.join("result.json").try_exists()? {
            paths.insert(dir.join("result.json"));
        }
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                let path = entry.path().join("result.json");
                if path.try_exists()? {
                    paths.insert(path);
                }
            }
        }
    }
    for path in paths {
        let mut doc = stored(&path)?;
        let batch = path
            .parent()
            .unwrap()
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        totals
            .left
            .merge(&strikes.mark(path.parent().unwrap(), &mut doc));
        let Some(Value::Array(attempts)) = doc.get_mut("attempts").map(Value::take) else {
            return Err(crate::files::at(&path, invalid()));
        };
        for (i, mut a) in attempts.into_iter().enumerate() {
            let id = field(&[&a], "run_id").map(String::from);
            if let Some(id) = &id {
                if !totals.seen.insert(id.clone()) {
                    continue;
                }
                // Older results only have prompt.md. Inspect its length, never
                // its contents, and never follow paths supplied by a result.
                if a["prompt_bytes"].is_null()
                    && id.len() <= 256
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                {
                    let logs = path.parent().unwrap().join(id);
                    if logs.symlink_metadata().is_ok_and(|m| m.is_dir())
                        && let Ok(meta) = logs.join("prompt.md").symlink_metadata()
                        && meta.is_file()
                    {
                        a["prompt_bytes"] = json!(meta.len());
                    }
                }
            }
            if a["void"] == true {
                continue;
            }
            totals.observe(
                &[&a, &doc],
                true,
                &id.unwrap_or_else(|| format!("{batch}#{}", i + 1)),
                bench_failure(&a)?,
            );
        }
    }
    Ok(())
}

pub(super) fn read(root: &Path, ledger_path: Option<&Path>, json: bool) -> io::Result<Value> {
    let mut totals = Totals::default();
    read_bench(root, &mut totals)?;
    let mut replay = ledger::Replay::default();
    let texts = match ledger_path {
        Some(file) if file.is_file() => {
            let mut bytes = Vec::new();
            ledger::source::file(file)?.read_to_end(&mut bytes)?;
            let text = String::from_utf8_lossy(&bytes).into_owned();
            vec![("records.jsonl".into(), text)]
        }
        Some(dir) => ledger::source::folder(dir).map_err(io::Error::other)?,
        None => ledger::source::records(root)?,
    };
    for (_, text) in &texts {
        replay.append(text.as_bytes())?;
    }
    let mut ledger = replay.finish();
    match ledger_path {
        // Records from elsewhere carry their own decisions.
        Some(_) => {
            crate::strike::Strikes::from_events(&crate::identity::rows(&texts)).apply(&mut ledger)
        }
        None => crate::strike::Strikes::load(root)?.apply(&mut ledger),
    }
    ledger.struck.retain(|id, _| !totals.seen.contains(id));
    totals.left.merge(&crate::strike::Left::of_ledger(&ledger));
    for (id, stages) in ledger.runs {
        if !stages.contains_key("end") || totals.seen.contains(&id) {
            continue;
        }
        let run = Value::Object(stages);
        totals.observe(
            &[&run["end"], &run["start"], &run["outcome"]],
            false,
            &id,
            ledger_failure(&run),
        );
    }
    Ok(totals.render(json))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_each_failure_kind_and_unknowns() {
        for (name, expected) in [
            ("launch", "cli"),
            ("provider_error", "provider"),
            ("timed_out", "timeout"),
            ("edit_format_error", "edit_format"),
            ("grader_failed", "grader"),
            ("failed_tests", "test_cmd"),
            ("failed_empty", "empty_diff"),
            ("partial_undo", "undo_survived"),
        ] {
            assert_eq!(named_kind(name), Some(expected), "{name}");
        }
        assert_eq!(named_kind(""), None);
        assert_eq!(named_kind("unrecognized"), None);
        assert_eq!(
            bench_failure(&json!({"pass": false, "failure_kind":"mystery"})).unwrap(),
            Some("unknown")
        );
        assert_eq!(
            bench_failure(&json!({"pass": false, "failure_kind":""})).unwrap(),
            Some("unknown")
        );
    }
}
