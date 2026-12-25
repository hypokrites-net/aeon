// SPDX-License-Identifier: BSD-3-Clause
//! `aeon run --explain RUN-ID`: what was asked of a run, what happened, the
//! likely cause, whose fault that is and what to do next. It reads the
//! records, the run's log folder and benchmark results, and starts nothing.

use super::record::{self, FIELDS};
use crate::{cause, secrets, strike};
use serde_json::{Map, Value, json};
use std::fmt::Write;
use std::io;
use std::path::{Path, PathBuf};

/// Kept of every run besides [`FIELDS`], so an old record can lack it too.
const ALWAYS: [&str; 4] = ["agent", "task", "exit", "duration_s"];

/// Everything known of `id` under the state dir `root`.
pub fn explain(root: &Path, id: &str) -> io::Result<Value> {
    let mut known = Map::new();
    let mut add = |part: &Value, over: bool| {
        for (key, value) in part.as_object().into_iter().flatten() {
            if !value.is_null() && (over || !known.contains_key(key)) {
                known.insert(key.clone(), value.clone());
            }
        }
    };
    let (mut found, mut landed, mut started) = (false, false, None);
    for e in strike::events(root)?.iter().filter(|e| e["run_id"] == id) {
        match e["event"].as_str() {
            Some("start") => {
                found = true;
                started = started.or(e["ts"].as_str().map(str::to_owned));
                add(e, false);
            }
            // Aeon's own end stands beside one a script recorded.
            Some("end") => {
                found = true;
                add(e, true);
            }
            Some("outcome") => {
                found = true;
                landed = e["result"] == "landed";
                add(&json!({"result": e["result"]}), true);
            }
            Some("verdict" | "note" | "progress" | "task-end") => found = true,
            _ => {}
        }
    }
    let mut logs = crate::ledger::own::log_folder(root, id);
    if let Some((dir, attempt)) = attempt(root, id) {
        found = true;
        add(&attempt, true);
        logs = Some(dir);
    }
    if !found {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no run {id} in {}", root.display()),
        ));
    }
    if known.get("duration_s").is_none() {
        let seconds = known.get("wall_s").cloned().or_else(|| {
            let minutes = known.get("wall_minutes")?.as_f64()?;
            Some(json!((minutes * 600.).round() / 10.))
        });
        known.extend(seconds.map(|s| ("duration_s".into(), s)));
    }
    let logs = logs.filter(|dir| dir.is_dir());
    if let Some(dir) = &logs {
        let kept = record::load(dir).filter(|r| r["run_id"] == id);
        for (key, value) in kept.iter().filter_map(Value::as_object).flatten() {
            if !value.is_null() {
                known.entry(key).or_insert(value.clone());
            }
        }
        // An older run kept its output, but nothing read from it.
        for (key, name) in [("stdout_tail", "stdout.log"), ("stderr_tail", "stderr.log")] {
            let text = record::output_tail(dir, name);
            if !text.is_empty() {
                known.entry(key).or_insert(text.into());
            }
        }
    }
    let ended =
        known.contains_key("exit") || known.contains_key("cause") || known.contains_key("reason");
    let (cause, line) = why(&known, landed, ended);
    let not_kept: Vec<&str> = ALWAYS
        .iter()
        .chain(FIELDS)
        .copied()
        .filter(|key| !known.contains_key(*key) && !matches!(*key, "cause" | "cause_line"))
        .collect();
    // Another program may have written the lines.
    for key in [crate::tools::OS, crate::tools::ACCOUNT] {
        if known
            .get(key)
            .is_some_and(|v| !crate::tools::allowed(key, v))
        {
            known.remove(key);
        }
    }
    let pick = |keys: &[&str]| -> Map<String, Value> {
        let found = |k: &&str| known.get(*k).map(|v| ((*k).to_owned(), v.clone()));
        keys.iter().filter_map(found).collect()
    };
    let mut doc = json!({
        "run_id": id,
        "asked": pick(&["agent", "task", "role", "model_asked", "model", "effort_asked", "effort", "prompt", "command"]),
        "happened": pick(&["ts", "exit", "duration_s", "first_output_ms", "output_bytes", "files_changed",
            "model_used", "effort_used", "cli", "cli_version", "os_account", "account", "harness", "result", "stdout_tail", "stderr_tail"]),
        "cause": cause,
        "line": secrets::blank(&line),
        "fault": cause::fault(&cause),
        "next": if ended { cause::next(&cause) } else { "Wait for its end, or look at it with aeon runs --json." },
        "not_kept": not_kept,
    });
    if let Some(at) = started {
        doc["happened"]["start"] = json!(at);
    }
    if let Some(dir) = logs {
        doc["log"] = json!(dir.to_string_lossy());
    }
    let strikes = strike::Strikes::load(root)?;
    if let Some(problem) = strikes
        .feedback
        .problem(&json!({"run_id":id,"cause":cause,"cause_line":line,"landed":landed}))
    {
        doc["known_problem"] = json!(problem);
        doc["next"] = json!(problem);
    }
    if let Some(s) = strikes.get(id) {
        doc["left_out"] = json!(strikes.why(id));
        doc["decided_by"] = json!(s.decided_by);
        doc["decided_key"] = json!(s.key);
        // Somebody looked at the run and said whose fault it was.
        if s.from != "cause" {
            doc["fault"] = json!(s.fault);
        }
        if s.from == "correction" {
            doc["cause"] = json!(s.fault);
            doc["line"] = json!(format!("its correction says {}", s.reason));
            doc["next"] = json!(cause::next(&s.fault));
        }
    }
    // Before there is a host nobody could name one.
    if let Some(of) = strikes.host(id)
        && strikes.book.hosts.own().is_some()
    {
        doc["host"] = crate::host::say(of).into();
    }
    if let Some((orchestrator, person)) = strikes.book.origin(id) {
        doc["orchestrator"] = json!(orchestrator);
        doc["for"] = json!(person);
    }
    if let Some(dispute) = strikes.book.disputes.get(id) {
        doc["disputed"] = dispute.clone();
    }
    let refused = strikes.book.refused.iter();
    let refused: Vec<_> = refused
        .filter(|r| r.run.as_deref() == Some(id))
        .map(|r| r.json())
        .collect();
    if !refused.is_empty() {
        doc["refused_decisions"] = json!(refused);
    }
    let signed = crate::identity::of_run(root, id)?;
    if !signed.is_empty() {
        doc["signed_records"] = json!(signed);
    }
    Ok(doc)
}

/// Where the run or benchmark attempt `id` logged.
pub(super) fn log_folder(root: &Path, id: &str) -> Option<PathBuf> {
    let bench = attempt(root, id).map(|(dir, _)| dir);
    bench.or_else(|| crate::ledger::own::log_folder(root, id))
}

/// The kept cause, or the best reading of what an older record holds.
pub(crate) fn why(known: &Map<String, Value>, landed: bool, ended: bool) -> (String, String) {
    let text = |key: &str| known.get(key).and_then(Value::as_str).unwrap_or_default();
    if !text("cause").is_empty() {
        return (text("cause").into(), text("cause_line").into());
    }
    if landed {
        return ("ok".into(), "the change landed".into());
    }
    if !ended {
        return ("unknown".into(), "no end was recorded".into());
    }
    let number = |key: &str| known.get(key).and_then(Value::as_u64);
    let changed = number("files_changed").or_else(|| {
        let unchanged = known.get("empty_diff")?.as_bool()?;
        Some(u64::from(!unchanged))
    });
    let heard = !text("stdout_tail").is_empty() || !text("stderr_tail").is_empty();
    let (cause, line) = cause::of(&cause::Facts {
        exit: known.get("exit").and_then(Value::as_i64),
        output_bytes: number("output_bytes"),
        stdout: text("stdout_tail"),
        stderr: text("stderr_tail"),
        files_changed: changed,
        change_asked: matches!(text("role"), "" | "code" | "coder"),
        ..Default::default()
    });
    match cause {
        "ok" if changed.is_none() && !heard => (
            "unknown".into(),
            "exit code 0, but what it printed and changed was not kept".into(),
        ),
        "unknown" | "failed" if !heard && !text("reason").is_empty() => {
            (cause.into(), text("reason").into())
        }
        _ => (cause.into(), line),
    }
}

/// A benchmark attempt: its log folder and its row in the result.
fn attempt(root: &Path, id: &str) -> Option<(PathBuf, Value)> {
    let row = |file: &Path| -> Option<Value> {
        let text = crate::bounded::read_text(file, crate::bounded::STATE_MAX).ok()?;
        let mut doc: Value = serde_json::from_str(&text).ok()?;
        let rows = doc["attempts"].as_array_mut()?;
        let mut a = rows.iter_mut().find(|a| a["run_id"] == id)?.take();
        for key in ["agent", "model", "effort"] {
            if a[key].is_null() {
                a[key] = doc[key].take();
            }
        }
        Some(a)
    };
    for bench in [crate::store::bench(root), crate::store::calibration(root)] {
        for pass in std::fs::read_dir(bench).into_iter().flatten().flatten() {
            let pass = pass.path();
            if let Some(a) = row(&pass.join("result.json")) {
                return Some((pass.join(id), a));
            }
            if let Some(a) = row(&pass.join("rating.json")) {
                let inner = id.splitn(4, '-').take(3).collect::<Vec<_>>().join("-");
                return Some((pass.join(inner).join(id), a));
            }
        }
    }
    None
}

/// The same in plain words.
pub fn text(doc: &Value) -> String {
    let line = |v: &Value| -> String {
        let s = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
        s.replace(char::is_control, " ")
    };
    let (asked, happened) = (&doc["asked"], &doc["happened"]);
    let mut out = format!("Run {}\n\nWhat was asked\n", line(&doc["run_id"]));
    let mut say = |label: &str, value: &Value| {
        if !value.is_null() {
            writeln!(out, "  {label}: {}", line(value)).unwrap();
        }
    };
    say("agent", &asked["agent"]);
    say("task", &asked["task"]);
    let or = |a: &str, b: &str| {
        if asked[a].is_null() {
            asked[b].clone()
        } else {
            asked[a].clone()
        }
    };
    say("model", &or("model_asked", "model"));
    say("effort", &or("effort_asked", "effort"));
    let prompt = &asked["prompt"];
    say(
        "prompt",
        if prompt["path"].is_null() {
            &prompt["hash"]
        } else {
            &prompt["path"]
        },
    );
    match asked["command"].as_array() {
        Some(words) => {
            let words: Vec<String> = words.iter().map(line).collect();
            say("command", &json!(words.join(" ")));
        }
        None => say("command", &asked["command"]),
    }
    out.push_str("\nWhat happened\n");
    let mut say = |label: &str, value: &Value, unit: &str| {
        if !value.is_null() {
            writeln!(out, "  {label}: {}{unit}", line(value)).unwrap();
        }
    };
    say("exit code", &happened["exit"], "");
    say("time", &happened["duration_s"], " s");
    say("first output after", &happened["first_output_ms"], " ms");
    say("printed", &happened["output_bytes"], " bytes");
    say("files changed", &happened["files_changed"], "");
    say("model used", &happened["model_used"], "");
    say("effort used", &happened["effort_used"], "");
    say("program", &happened["cli"], "");
    say("version", &happened["cli_version"], "");
    say("provider account", &happened[crate::tools::ACCOUNT], "");
    say("system account", &happened[crate::tools::OS], "");
    say("result", &happened["result"], "");
    let fault = match doc["fault"].as_str() {
        Some("setup") => "the setup, not the model",
        Some("provider") => "the provider, not the model",
        Some("model") => "the model, or what it was asked",
        Some("record") => "the record, not the model",
        Some("nobody") => "nobody's",
        _ => "not known",
    };
    write!(
        out,
        "\nLikely cause: {}\n  {}\nFault: {fault}\nNext: {}\n",
        line(&doc["cause"]),
        line(&doc["line"]),
        line(&doc["next"])
    )
    .unwrap();
    if !doc["left_out"].is_null() {
        writeln!(
            out,
            "Counts in no figure: {} (decided by {})",
            line(&doc["left_out"]),
            line(&doc["decided_by"])
        )
        .unwrap();
        if !doc["decided_key"].is_null() {
            writeln!(
                out,
                "Signed by {} with the key {}",
                line(&doc["decided_by"]),
                line(&doc["decided_key"])
            )
            .unwrap();
        }
    }
    if !doc["host"].is_null() {
        writeln!(out, "Made on: {}", line(&doc["host"])).unwrap();
    }
    if !doc["orchestrator"].is_null() {
        writeln!(
            out,
            "Task of {}, for {}",
            line(&doc["orchestrator"]),
            line(&doc["for"])
        )
        .unwrap();
    }
    if !doc["disputed"].is_null() {
        let d = &doc["disputed"];
        writeln!(
            out,
            "Disputed by {}: {}",
            line(&d["by"]),
            line(&d["reason"])
        )
        .unwrap();
    }
    for r in doc["signed_records"].as_array().into_iter().flatten() {
        writeln!(
            out,
            "Record {}, {}: {}",
            line(&r["number"]),
            line(&r["event"]),
            line(&r["say"])
        )
        .unwrap();
    }
    for r in doc["refused_decisions"].as_array().into_iter().flatten() {
        writeln!(
            out,
            "A {} by {} does not count: {}",
            line(&r["event"]),
            line(&r["by"]),
            line(&r["why"])
        )
        .unwrap();
    }
    if !doc["log"].is_null() {
        writeln!(out, "Logs: {}", line(&doc["log"])).unwrap();
    }
    let missing: Vec<&str> = doc["not_kept"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if !missing.is_empty() {
        writeln!(out, "Not kept for this run: {}", missing.join(", ")).unwrap();
    }
    out.truncate(out.trim_end().len());
    out
}

#[cfg(test)]
#[path = "explain_tests.rs"]
mod tests;
