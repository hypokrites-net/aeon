// SPDX-License-Identifier: BSD-3-Clause
//! Calibration evidence is independent of the placement decision. A stopped
//! pass or a historical import can add observations, never a promotion.
use super::{ab, harness_errors, placed, task_rate};
use crate::bench;
use crate::names::agent_name;
use crate::strike::{Left, Strikes};
use serde_json::{Value, json};
use std::{collections::HashSet, fs, io, path::Path};

/// A result can be imported repeatedly or appear again in a resumed pass.
/// Each run ID contributes once, including spoiled attempts (for diagnostics).
fn merge(groups: &mut Vec<Value>, model: &str, doc: &Value, ts: u64) -> usize {
    let fp = bench::split_fingerprint(doc);
    let role = bench::role(doc).unwrap_or("coder");
    let index = groups
        .iter()
        .position(|g| {
            g["model"] == model
                && bench::role(g).ok() == Some(role)
                && g["suite"] == doc["suite"]
                && g["measurement"] == fp["measurement"]
        })
        .unwrap_or_else(|| {
            groups.push(
                json!({"model":model, "suite":doc["suite"], "template":doc["template"],
            "measurement":fp["measurement"], "builds":[], "attempts":[]}),
            );
            groups.len() - 1
        });
    let group = &mut groups[index];
    group["role"] = json!(role);
    let builds = group["builds"].as_array_mut().unwrap();
    if !fp["build"].is_null() && !builds.contains(&fp["build"]) {
        builds.push(fp["build"].clone());
    }
    let attempts = group["attempts"].as_array_mut().unwrap();
    let before = attempts.len();
    let mut seen: HashSet<String> = attempts
        .iter()
        .filter_map(|a| a["run_id"].as_str().map(str::to_owned))
        .collect();
    for a in doc["attempts"].as_array().into_iter().flatten() {
        if let Some(id) = a["run_id"].as_str()
            && !seen.insert(id.to_owned())
        {
            continue;
        }
        attempts.push(kept(a, role));
    }
    let added = attempts.len() - before;
    summarize(group);
    if ts >= group["timestamp"].as_u64().unwrap_or_default() {
        group["timestamp"] = json!(ts);
        group["reason"] = doc["error"].as_str().or(doc["reason"].as_str()).into();
        group["partial"] = json!(doc["partial"] == true || group["reason"].is_string());
    }
    added
}

/// What the state keeps of an attempt: what a summary is worked out from.
/// The whole attempt stays in the result file of its pass.
fn kept(a: &Value, role: &str) -> Value {
    let mut out = json!({"role": role});
    for key in ["run_id", "task", "trial", "pass", "harness", "review"] {
        if let Some(v) = a.get(key) {
            out[key] = v.clone();
        }
    }
    out
}

/// Work out a group's `summary` from its attempts.
fn summarize(group: &mut Value) {
    let attempts = group["attempts"].as_array().map_or(&[][..], Vec::as_slice);
    let judged = attempts.iter().filter(|a| a["harness"].is_null());
    let n = judged.clone().count();
    let passed = judged.filter(|a| a["pass"] == true).count();
    let (k, tasks) = task_rate(group);
    let role = bench::role(group).unwrap_or("coder");
    let mut summary = json!({"model":group["model"], "role":role, "suite":group["suite"], "template":group["template"],
        "tier":group["template"].as_str().and_then(ab::tier_of_id).map(|tier| tier.name()),
        "measurement":group["measurement"], "unit":"task", "n":tasks, "passed":k,
        "pass_rate":(tasks > 0).then(|| k as f64 / tasks as f64),
        "attempts_judged":n, "attempts_passed":passed, "harness":harness_errors(group)});
    if bench::reviewer::supports(role) {
        summary["review"] = bench::reviewer::summary(attempts);
    }
    group["summary"] = summary;
}

/// Leave the struck attempts out of the measurements stored in `state`, for
/// showing them: a level already given stays until the next calibration.
pub(crate) fn strike(state: &mut Value, strikes: &Strikes) {
    for (name, a) in state
        .get_mut("agents")
        .and_then(Value::as_object_mut)
        .into_iter()
        .flatten()
    {
        let Some(t) = a.get_mut("tune").and_then(Value::as_object_mut) else {
            continue;
        };
        let mut left = Left::default();
        let mut changed = vec![];
        let groups = t.get_mut("measurements").and_then(Value::as_array_mut);
        for group in groups.into_iter().flatten() {
            let before = left.n;
            for attempt in group
                .get_mut("attempts")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                let id = attempt["run_id"].as_str().unwrap_or_default().to_owned();
                if let Some(why) = strikes.why(&id) {
                    if attempt["harness"].is_null() {
                        attempt["harness"] = json!(crate::strike::LEFT);
                    }
                    left.add(name, &why, &strikes.who(&id));
                }
            }
            if left.n > before {
                summarize(group);
                changed.push(group["summary"].clone());
            }
        }
        if left.n == 0 {
            continue;
        }
        let tier = t.get("tier").cloned().unwrap_or_default();
        let mut rate = None;
        for row in t
            .get_mut("results")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            // Pooled groups have a setup each; a tier's row names its own set.
            let new = changed.iter().find(|s| {
                s["suite"] == row["suite"]
                    && s["template"] == row["template"]
                    && (row["measurement"].is_null() || s["measurement"] == row["measurement"])
            });
            let Some(new) = new else { continue };
            for key in [
                "n",
                "passed",
                "pass_rate",
                "attempts_judged",
                "attempts_passed",
                "harness",
            ] {
                if !row[key].is_null() {
                    row[key] = new[key].clone();
                }
            }
            let (k, n) = (new["passed"].as_u64(), new["n"].as_u64());
            if !row["ci95"].is_null() {
                let ci = crate::profile::wilson(k.unwrap_or(0), n.unwrap_or(0));
                row["ci95"] = if n > Some(0) {
                    json!([ci.0, ci.1])
                } else {
                    Value::Null
                };
            }
            if n == Some(0) {
                row["note"] = json!("not measured");
            }
            if row["tier"] == tier {
                rate = Some(new["pass_rate"].clone());
            }
        }
        if let Some(rate) = rate
            && t.get("rate").is_some_and(Value::is_number)
        {
            t.insert("rate".into(), rate);
        }
        t.insert("left_out".into(), left.json());
    }
}

pub(super) fn retain(
    a: &mut Value,
    model: &str,
    docs: &[Value],
    ts: u64,
    reason: Option<&str>,
) -> usize {
    let active = placed(a);
    let t = &mut a["tune"];
    let role = docs
        .last()
        .and_then(|d| bench::role(d).ok())
        .unwrap_or("coder");
    if active {
        t["role"] = json!("coder");
    }
    if !t["measurements"].is_array() {
        t["measurements"] = json!([]);
    }
    let groups = t["measurements"].as_array_mut().unwrap();
    let mut added = 0;
    for doc in docs {
        added += merge(groups, model, doc, doc["timestamp"].as_u64().unwrap_or(ts));
    }
    if !active {
        let results: Vec<_> = groups.iter().map(|g| g["summary"].clone()).collect();
        t["results"] = json!(results);
        if ts >= t["timestamp"].as_u64().unwrap_or_default() {
            t["timestamp"] = json!(ts);
            t["role"] = json!(role);
            t["model"] = json!(model);
            t["partial"] = json!(reason.is_some());
            t["status"] = json!(if reason.is_some() {
                "partial"
            } else {
                "imported"
            });
            t["reason"] = json!(reason);
        }
    }
    if let Some(why) = reason
        && ts >= t["last_partial"]["timestamp"].as_u64().unwrap_or_default()
    {
        t["last_partial"] =
            json!({"timestamp":ts, "role":role, "model":model, "partial":true, "reason":why});
    }
    added
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid calibration result")
}

fn label<'a>(d: &'a Value, key: &str) -> io::Result<&'a str> {
    d[key]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control))
        .ok_or_else(invalid)
}

fn validate(doc: &Value) -> io::Result<()> {
    for k in ["agent", "model", "suite", "suite_hash", "template"] {
        label(doc, k)?;
    }
    let name = label(doc, "suite")?;
    let role = bench::role(doc)?;
    if !(name.starts_with("calibration")
        || matches!(name, "role-reviewer" | "role-tester" | "role-docs"))
        || bench::role(&bench::suite(name).ok_or_else(invalid)?)? != role
        || !doc["timestamp"].is_u64()
        || !doc["harness"].is_object()
        || !(doc["error"].is_null() || doc["error"].is_string())
    {
        return Err(invalid());
    }
    for a in doc["attempts"].as_array().ok_or_else(invalid)? {
        label(a, "task")?;
        label(a, "run_id")?;
        if bench::role(a)? != role
            || !a["pass"].is_boolean()
            || !matches!(a["trial"].as_u64(), Some(1..=10))
            || !(a["harness"].is_null() || a["harness"].is_string())
        {
            return Err(invalid());
        }
    }
    Ok(())
}

/// Accept a single result folder or the calibration directory. Validate all
/// inputs before taking the state lock. Never replay spend or approvals.
pub(crate) fn import_results(root: &Path, dir: &Path) -> io::Result<Value> {
    let mut paths = vec![];
    let single = dir.join("result.json");
    if single.try_exists()? {
        paths.push(single);
    } else {
        for entry in fs::read_dir(dir).map_err(|e| crate::files::at(dir, e))? {
            let e = entry?;
            if e.file_type()?.is_dir() && e.path().join("result.json").try_exists()? {
                paths.push(e.path().join("result.json"));
                if paths.len() > 4096 {
                    return Err(invalid());
                }
            }
        }
    }
    if paths.is_empty() {
        return Err(invalid());
    }
    paths.sort();
    let mut size = 0;
    let mut docs = vec![];
    let mut skipped = 0;
    let strikes = crate::strike::Strikes::load(root)?;
    for path in paths {
        let text = bench::bounded(&path)?;
        size += text.len();
        if size > 32 * 1024 * 1024 {
            return Err(invalid());
        }
        let mut doc: Value =
            serde_json::from_str(&text).map_err(|e| crate::files::at(&path, e.into()))?;
        if !doc["void"].is_null() && doc["void"] != false {
            skipped += 1;
            continue;
        }
        // Older plain calibration runs wrote null despite using the default prompt.
        if doc.get("template") == Some(&Value::Null)
            && label(&doc, "suite")?.starts_with("calibration")
        {
            doc["template"] = json!(bench::DEFAULT_TEMPLATE);
        }
        validate(&doc)?;
        let left = strikes.mark(path.parent().unwrap_or(dir), &mut doc);
        if left.n > 0
            && doc["attempts"]
                .as_array()
                .is_some_and(|a| a.iter().all(|a| a["void"] == true))
        {
            skipped += 1;
            continue;
        }
        docs.push(doc);
    }
    docs.sort_by_key(|d| d["timestamp"].as_u64());
    let mut added = 0;
    if !docs.is_empty() {
        ab::update_state(root, |state| {
            if !state.is_object() || !(state["agents"].is_null() || state["agents"].is_object()) {
                return Err(invalid());
            }
            for doc in &docs {
                let agent = agent_name(label(doc, "agent")?);
                let a = &mut state["agents"][&agent];
                if !(a.is_null() || a.is_object())
                    || !(a["tune"].is_null() || a["tune"].is_object())
                {
                    return Err(invalid());
                }
                let reason = doc["error"]
                    .as_str()
                    .or(doc["reason"].as_str())
                    .or_else(|| (doc["partial"] == true).then_some("interrupted"));
                added += retain(
                    a,
                    label(doc, "model")?,
                    std::slice::from_ref(doc),
                    doc["timestamp"].as_u64().ok_or_else(invalid)?,
                    reason,
                );
            }
            Ok(())
        })?;
    }
    Ok(json!({"imported":docs.len(), "attempts_added":added, "skipped_void":skipped}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document() -> Value {
        json!({"agent":"agent-a", "model":"model-a", "suite":"calibration-rust",
        "suite_hash":"hash-a", "template":"T3-v1", "timestamp":10,
        "harness":{}, "attempts":[
            {"task":"one", "run_id":"r1", "trial":1, "pass":true},
            {"task":"two", "run_id":"r2", "trial":10, "pass":false}
        ]})
    }

    #[test]
    fn validation_checks_labels_roles_and_attempt_boundaries() {
        let doc = document();
        assert!(validate(&doc).is_ok());
        for (key, value) in [
            ("agent", json!(" ")),
            ("model", json!("x\ny")),
            ("suite_hash", json!("x".repeat(1025))),
            ("timestamp", json!(-1)),
            ("harness", json!([])),
            ("attempts", json!({})),
            ("suite", json!("unknown")),
        ] {
            let mut bad = doc.clone();
            bad[key] = value;
            assert!(validate(&bad).is_err(), "{key}");
        }
        for (key, value) in [
            ("trial", json!(0)),
            ("trial", json!(11)),
            ("pass", json!(1)),
            ("run_id", json!("")),
            ("role", json!("tester")),
            ("harness", json!(true)),
        ] {
            let mut bad = doc.clone();
            bad["attempts"][0][key] = value;
            assert!(validate(&bad).is_err(), "{key}");
        }
        let mut empty = doc;
        empty["attempts"] = json!([]);
        assert!(validate(&empty).is_ok());
    }

    #[test]
    fn retain_deduplicates_and_preserves_newer_metadata() {
        let mut agent = json!({});
        let mut doc = document();
        doc["attempts"][0]["cause_line"] = json!("long");
        assert_eq!(
            retain(
                &mut agent,
                "model-a",
                std::slice::from_ref(&doc),
                20,
                Some("stopped")
            ),
            2
        );
        assert_eq!(retain(&mut agent, "model-a", &[doc], 15, None), 0);
        assert_eq!(agent["tune"]["status"], "partial");
        assert_eq!(agent["tune"]["timestamp"], 20);
        assert_eq!(agent["tune"]["measurements"][0]["summary"]["n"], 2);
        assert_eq!(agent["tune"]["measurements"][0]["summary"]["passed"], 1);
        // Only what a summary needs is kept a second time.
        assert_eq!(
            agent["tune"]["measurements"][0]["attempts"][0],
            json!({"role":"coder", "run_id":"r1", "task":"one", "trial":1, "pass":true})
        );
        assert_eq!(agent["tune"]["last_partial"]["reason"], "stopped");
        assert_eq!(retain(&mut agent, "model-b", &[document()], 30, None), 2);
        assert_eq!(agent["tune"]["measurements"].as_array().unwrap().len(), 2);
        assert_eq!(agent["tune"]["status"], "imported");
        assert_eq!(agent["tune"]["model"], "model-b");
        assert_eq!(agent["tune"]["measurements"][1]["builds"], json!([]));
        retain(&mut agent, "model-c", &[document()], 30, None);
        assert_eq!(agent["tune"]["model"], "model-c", "the same time replaces");
    }

    #[test]
    fn retain_empty_and_placed_state() {
        let mut agent = json!({"tune":{"status":"placed", "model":"chosen"}});
        assert_eq!(retain(&mut agent, "other", &[], 4, Some("paused")), 0);
        assert_eq!(agent["tune"]["model"], "chosen");
        assert_eq!(agent["tune"]["status"], "placed");
        assert_eq!(agent["tune"]["measurements"], json!([]));
        assert_eq!(agent["tune"]["last_partial"]["timestamp"], 4);
    }

    /// Each bound is exact: the longest and the first refused value.
    #[test]
    fn validation_bounds_are_exact() {
        for (key, good, bad) in [
            ("agent", json!("x".repeat(1024)), json!("x".repeat(1025))),
            ("template", json!("T1"), Value::Null),
            ("suite", json!("calibration-t1"), json!("core")),
            ("error", json!("stopped"), json!(false)),
            ("error", Value::Null, json!({})),
            ("role", json!("coder"), json!("reviewer")),
            ("role", json!("coder"), json!("nap")),
        ] {
            let mut doc = document();
            doc[key] = good;
            assert!(validate(&doc).is_ok(), "{key}");
            doc[key] = bad;
            assert!(validate(&doc).is_err(), "{key}");
        }
        for (key, good, bad) in [
            ("trial", json!(10), json!(11)),
            ("harness", json!("provider"), json!(1)),
            ("role", json!("coder"), json!("reviewer")),
            ("task", json!("t"), json!("\u{7}")),
        ] {
            let mut doc = document();
            doc["attempts"][1][key] = good;
            assert!(validate(&doc).is_ok(), "{key}");
            doc["attempts"][1][key] = bad;
            assert!(validate(&doc).is_err(), "{key}");
        }
        for (suite, role) in [
            ("role-reviewer", "reviewer"),
            ("role-tester", "tester"),
            ("role-docs", "ui-docs"),
        ] {
            let mut doc = document();
            doc["suite"] = json!(suite);
            doc["attempts"] = json!([]);
            assert!(validate(&doc).is_err(), "{suite} is not a coder's");
            doc["role"] = json!(role);
            assert!(validate(&doc).is_ok(), "{suite}");
        }
    }

    #[test]
    fn groups_split_by_measurement_and_pool_builds() {
        let mut agent = json!({});
        let mut doc = document();
        doc["harness"] = json!({"aeon": "b1", "test_command": "a"});
        doc["attempts"][0]["harness"] = json!("provider");
        assert_eq!(retain(&mut agent, "m", &[doc.clone()], 1, None), 2);
        assert_eq!(agent["tune"]["timestamp"], 1);
        let summary = &agent["tune"]["measurements"][0]["summary"];
        assert_eq!(summary["harness"], json!({"provider": 1}));
        assert_eq!(
            (&summary["attempts_judged"], &summary["attempts_passed"]),
            (&json!(1), &json!(0))
        );
        assert_eq!(
            (&summary["n"], &summary["passed"], &summary["pass_rate"]),
            (&json!(1), &json!(0), &json!(0.0))
        );
        assert_eq!(summary["tier"], "T3");
        assert!(summary.get("review").is_none());
        // Another build of the same measurement joins it, once.
        doc["harness"]["aeon"] = json!("b2");
        doc["attempts"] = json!([
            {"task":"one", "run_id":"r3", "trial":2, "pass":true},
            {"task":"three", "trial":1, "pass":true},
            {"task":"three", "trial":2, "pass":true}
        ]);
        assert_eq!(
            retain(&mut agent, "m", &[doc.clone(), doc.clone()], 1, None),
            5,
            "a run ID counts once; attempts without one cannot be told apart"
        );
        let groups = agent["tune"]["measurements"].as_array().unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["builds"], json!(["b1", "b2"]));
        assert_eq!(groups[0]["summary"]["n"], 3);
        assert_eq!(groups[0]["summary"]["passed"], 2);
        assert_eq!(groups[0]["attempts"][2]["role"], "coder");
        // A different command or suite is another measurement.
        let mut command = doc.clone();
        command["harness"]["test_command"] = json!("b");
        let mut suite = doc.clone();
        suite["suite"] = json!("calibration-t2");
        let mut role = doc;
        role["role"] = json!("reviewer");
        retain(&mut agent, "m", &[command, suite, role], 2, None);
        let tune = &agent["tune"];
        assert_eq!(tune["measurements"].as_array().unwrap().len(), 4);
        assert_eq!(tune["results"].as_array().unwrap().len(), 4);
        assert_eq!(tune["results"][3], tune["measurements"][3]["summary"]);
        assert_eq!(tune["role"], "reviewer");
        let review = tune["results"][3].as_object().unwrap();
        assert_eq!(review["review"], Value::Null, "unscored rows give no score");
        assert!(review.contains_key("review"));
    }

    #[test]
    fn a_group_keeps_its_newest_reason() {
        let mut agent = json!({});
        let mut push = |ts: u64, error: Value, reason: Value, partial: Value| {
            let mut doc = document();
            doc["timestamp"] = json!(ts);
            doc["error"] = error;
            doc["reason"] = reason;
            doc["partial"] = partial;
            retain(&mut agent, "m", &[doc], 1, None);
            let g = &agent["tune"]["measurements"][0];
            (
                g["timestamp"].as_u64().unwrap(),
                g["reason"].as_str().map(str::to_owned),
                g["partial"].as_bool().unwrap(),
            )
        };
        let null = || Value::Null;
        assert_eq!(push(5, null(), null(), json!(true)), (5, None, true));
        assert_eq!(
            push(5, json!("e"), json!("r"), null()),
            (5, Some("e".into()), true),
            "the same time replaces"
        );
        assert_eq!(
            push(4, null(), json!("old"), null()),
            (5, Some("e".into()), true),
            "an older result does not"
        );
        assert_eq!(
            push(6, null(), json!("r"), null()),
            (6, Some("r".into()), true)
        );
        assert_eq!(push(7, null(), null(), null()), (7, None, false));
    }

    #[test]
    fn a_placed_agent_only_gains_measurements() {
        let mut agent = json!({"tune":{"status":"placed", "model":"chosen", "timestamp":3,
            "results":["kept"], "role":"old", "last_partial":{"timestamp":9, "reason":"newer"}}});
        assert_eq!(
            retain(&mut agent, "other", &[document()], 8, Some("late")),
            2
        );
        let tune = &agent["tune"];
        assert_eq!(tune["results"], json!(["kept"]));
        assert_eq!(
            (&tune["status"], &tune["model"]),
            (&json!("placed"), &json!("chosen"))
        );
        assert_eq!(
            (&tune["timestamp"], &tune["role"]),
            (&json!(3), &json!("coder"))
        );
        assert_eq!(tune["measurements"][0]["model"], "other");
        assert_eq!(tune["last_partial"]["reason"], "newer");
        retain(&mut agent, "other", &[], 9, Some("same time"));
        assert_eq!(
            agent["tune"]["last_partial"],
            json!({"timestamp":9, "role":"coder", "model":"other", "partial":true,
                "reason":"same time"})
        );
    }

    struct Dirs(crate::scratch::Scratch);

    impl Dirs {
        fn new(name: &str) -> Self {
            let dir = crate::scratch::test_dir(&format!("evidence-{name}"));
            fs::create_dir_all(dir.join("state")).unwrap();
            fs::create_dir_all(dir.join("in")).unwrap();
            Self(dir)
        }
        fn write(&self, name: &str, doc: &Value) {
            let dir = self.0.join("in").join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("result.json"), doc.to_string()).unwrap();
        }
        fn import(&self) -> io::Result<Value> {
            import_results(&self.0.join("state"), &self.0.join("in"))
        }
        fn state(&self) -> Value {
            ab::load_state(&self.0.join("state")).unwrap()
        }
        fn stored(&self) -> bool {
            self.0.join("state").join(ab::STATE).exists()
        }
    }

    #[test]
    fn import_takes_one_folder_or_every_result_under_it() {
        let dirs = Dirs::new("folders");
        assert!(dirs.import().is_err(), "nothing to import");
        fs::create_dir_all(dirs.0.join("in/empty")).unwrap();
        fs::write(dirs.0.join("in/notes.txt"), "x").unwrap();
        assert!(dirs.import().is_err());
        dirs.write("void", &json!({"void":"broken test"}));
        assert_eq!(
            dirs.import().unwrap(),
            json!({"imported":0, "attempts_added":0, "skipped_void":1})
        );
        assert!(!dirs.stored(), "nothing to keep, nothing written");

        // The newest result is merged last, whatever its folder is called.
        let mut newest = document();
        newest["timestamp"] = json!(30);
        newest["model"] = json!("newest");
        newest["void"] = json!(false);
        newest["agent"] = json!(" codex ");
        let mut older = document();
        older["agent"] = json!("Codex");
        older["template"] = Value::Null;
        dirs.write("a", &newest);
        dirs.write("b", &older);
        assert_eq!(
            dirs.import().unwrap(),
            json!({"imported":2, "attempts_added":4, "skipped_void":1})
        );
        let state = dirs.state();
        assert_eq!(state["agents"].as_object().unwrap().len(), 1, "one agent");
        let tune = &state["agents"]["Codex"]["tune"];
        assert_eq!(
            (&tune["model"], &tune["timestamp"]),
            (&json!("newest"), &json!(30))
        );
        assert_eq!(tune["measurements"][0]["model"], "model-a");
        assert_eq!(tune["measurements"][0]["template"], bench::DEFAULT_TEMPLATE);
        assert_eq!(tune["status"], "imported");

        // A result.json in the folder itself is the only one read.
        dirs.write("", &older);
        assert_eq!(
            dirs.import().unwrap(),
            json!({"imported":1, "attempts_added":0, "skipped_void":0})
        );
    }

    #[test]
    fn import_says_why_a_result_is_partial() {
        for (error, reason, partial, want) in [
            (json!("cap"), json!("other"), json!(true), Some("cap")),
            (Value::Null, json!("paused"), Value::Null, Some("paused")),
            (Value::Null, Value::Null, json!(true), Some("interrupted")),
            (Value::Null, Value::Null, json!(false), None),
        ] {
            let dirs = Dirs::new("partial");
            let mut doc = document();
            doc["error"] = error;
            doc["reason"] = reason;
            doc["partial"] = partial;
            dirs.write("", &doc);
            dirs.import().unwrap();
            let tune = &dirs.state()["agents"]["agent-a"]["tune"];
            assert_eq!(tune["reason"], json!(want));
            assert_eq!(tune["partial"], want.is_some());
            assert_eq!(tune["last_partial"]["reason"], json!(want));
            let status = if want.is_some() {
                "partial"
            } else {
                "imported"
            };
            assert_eq!(tune["status"], status);
        }
    }

    #[test]
    fn a_refused_import_changes_nothing() {
        let dirs = Dirs::new("refused");
        dirs.write("a", &document());
        let mut bad = document();
        bad["attempts"][0]["pass"] = json!("yes");
        dirs.write("b", &bad);
        assert!(dirs.import().is_err());
        assert!(!dirs.stored(), "all are checked before any is kept");
        // Only calibration results may leave the template out.
        let mut role = document();
        role["suite"] = json!("role-reviewer");
        role["role"] = json!("reviewer");
        role["attempts"] = json!([]);
        dirs.write("b", &role);
        assert_eq!(dirs.import().unwrap()["imported"], 2);
        role["template"] = Value::Null;
        dirs.write("b", &role);
        assert!(dirs.import().is_err());
        // Old runs wrote a null template; one that is absent is malformed.
        let mut absent = document();
        absent.as_object_mut().unwrap().remove("template");
        dirs.write("b", &absent);
        assert!(dirs.import().is_err());
        fs::write(dirs.0.join("in/b/result.json"), "{").unwrap();
        assert!(dirs.import().is_err());
        fs::remove_dir_all(dirs.0.join("in/b")).unwrap();
        let state = dirs.0.join("state").join(ab::STATE);
        for broken in [
            json!([]),
            json!({"agents": []}),
            json!({"agents": {"agent-a": 5}}),
            json!({"agents": {"agent-a": {"tune": "x"}}}),
        ] {
            fs::write(&state, broken.to_string()).unwrap();
            assert!(dirs.import().is_err(), "{broken}");
            assert_eq!(fs::read_to_string(&state).unwrap(), broken.to_string());
        }
        fs::write(&state, r#"{"agents":{"agent-a":{"tune":null}}}"#).unwrap();
        assert_eq!(dirs.import().unwrap()["attempts_added"], 2);
    }

    /// 32 MiB over all results together, void ones included.
    #[test]
    fn an_import_is_bounded_as_a_whole() {
        let dirs = Dirs::new("size");
        let mut text = r#"{"void":true}"#.to_owned();
        text.push_str(&" ".repeat((1 << 20) - text.len()));
        for n in 0..32 {
            let dir = dirs.0.join(format!("in/{n}"));
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("result.json"), &text).unwrap();
        }
        assert_eq!(dirs.import().unwrap()["skipped_void"], 32);
        dirs.write("one-more", &json!({"void": true}));
        assert!(dirs.import().is_err());
    }
}
