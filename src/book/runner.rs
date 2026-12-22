// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use crate::bench;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn suite(name: &str) -> io::Result<Value> {
    if !safe(name) || !name.starts_with("book-") {
        return Err(invalid());
    }
    let v = read(&Path::new("bench/book").join(format!("{name}.json")))?;
    if v["suite"] != name
        || !v["tasks"].as_array().is_some_and(|ts| {
            !ts.is_empty()
                && ts.iter().all(|t| {
                    safe(string(t, "id"))
                        && t["role"] == v["role"]
                        && t["split"] != "held-out"
                        && t.get("files").is_none()
                })
        })
    {
        return Err(invalid());
    }
    Ok(v)
}

pub(super) fn tag(doc: &mut Value, s: &Value) -> io::Result<()> {
    if doc["suite_hash"] != bench::suite_hash(s) || doc["role"] != s["role"] {
        return Err(invalid());
    }
    let attempts = doc["attempts"].as_array_mut().ok_or_else(invalid)?;
    let tasks = s["tasks"].as_array().ok_or_else(invalid)?;
    for a in attempts {
        let t = tasks
            .iter()
            .find(|t| t["id"] == a["task"])
            .ok_or_else(invalid)?;
        a["item"] = json!({
            "type": t["type"],
            "scope": t["scope"],
            "split": t["split"],
            "source": t["source"]
        });
        a["answer_check"] = t["answer_check"]["kind"].clone();
        a["role"] = t["role"].clone();
        a["language"] = t["language"].clone();
    }
    Ok(())
}

pub(super) fn verify(s: &Value) -> io::Result<Value> {
    let mut tasks = vec![];
    let task_list = s["tasks"].as_array().ok_or_else(invalid)?;
    for t in task_list {
        let kind = string(&t["answer_check"], "kind");
        let mut result = if kind == "tests" {
            let mut one = s.clone();
            one["tasks"] = json!([t]);
            let dir = std::env::temp_dir().join(format!(
                "book-{}-{}",
                std::process::id(),
                string(t, "id")
            ));
            fs::create_dir(&dir)?;
            let _guard = bench::Scratch(&dir);
            let v = bench::verify(&one, &dir, bench::success)?;
            json!({"pass":v["ok"],"details":v["tasks"]})
        } else {
            let gold = if t["defects"].is_array() {
                &t["defects"]
            } else if kind == "computed" {
                &t["required"]
            } else {
                &t["gold"]
            };
            let mut v = checks::grade(t, gold)?;
            if kind != "external-tests" && checks::grade(t, &Value::Null)?["pass"] == true {
                v["pass"] = json!(false)
            }
            v
        };
        result["task"] = t["id"].clone();
        result["kind"] = json!(kind);
        tasks.push(result)
    }
    Ok(
        json!({"suite":s["suite"],"role":s["role"],"ok":tasks.iter().all(|t|t["pass"]==true),"tasks":tasks}),
    )
}

pub fn execute(args: Vec<OsString>) -> io::Result<Value> {
    let args = bench::benchmark_mode(args)?;
    let op = args.first().and_then(|x| x.to_str()).unwrap_or("");
    let end = args.iter().position(|x| x == "--").unwrap_or(args.len());
    let flag = |k: &str| {
        args[..end]
            .windows(2)
            .find(|p| p[0] == k)
            .and_then(|p| p[1].to_str())
    };
    if op == "import"
        && let Some(dir) = args.get(1)
    {
        let file = Path::new(dir).join("result.json");
        if file.is_file() {
            let mut d = read(&file)?;
            if string(&d, "suite").starts_with("book-") {
                let s = suite(string(&d, "suite"))?;
                tag(&mut d, &s)?;
                if d["void"] == true {
                    return Ok(json!({"skipped_void":1}));
                }
                return crate::prompt::ab::update_state(
                    &bench::root_of(op, flag("--root").map(PathBuf::from)),
                    |state| {
                        let mut count = 0;
                        for a in d["attempts"].as_array().unwrap() {
                            let id = string(a, "run_id");
                            if id.is_empty() || !a["pass"].is_boolean() {
                                return Err(invalid());
                            }
                            if state["book"][id].is_null() {
                                let mut row = a.clone();
                                for k in ["agent", "model", "suite", "timestamp"] {
                                    row[k] = d[k].clone()
                                }
                                state["book"][id] = row;
                                count += 1
                            }
                        }
                        Ok(json!({"imported":1,"attempts_added":count}))
                    },
                );
            }
        }
    }
    let Some(name) = flag("--suite").filter(|s| s.starts_with("book-")) else {
        return bench::execute_inner(args, false, None);
    };
    let s = suite(name)?;
    if op == "verify" {
        return verify(&s);
    }
    if op != "run" {
        return Err(invalid());
    }
    let mut seen = BTreeSet::new();
    for pair in args[1..end].chunks(2) {
        let key = pair[0].to_str().ok_or_else(invalid)?;
        if !matches!(
            key,
            "--agent"
                | "--model"
                | "--provider"
                | "--effort"
                | "--trials"
                | "--timeout"
                | "--root"
                | "--suite"
        ) || !seen.insert(key)
            || pair.len() != 2
            || pair[1].is_empty()
        {
            return Err(invalid());
        }
    }
    if end + 1 == args.len() {
        return Err(invalid());
    }
    let trials = flag("--trials")
        .unwrap_or("3")
        .parse()
        .map_err(|_| invalid())?;
    let timeout = flag("--timeout")
        .unwrap_or("900")
        .parse()
        .map_err(|_| invalid())?;
    if !(1..=10).contains(&trials) || !(1..=7200).contains(&timeout) {
        return Err(invalid());
    }
    let cfg = bench::Config {
        root: bench::root_of(op, flag("--root").map(PathBuf::from)),
        agent: flag("--agent").ok_or_else(invalid)?.into(),
        model: flag("--model").unwrap_or("unknown").into(),
        provider: flag("--provider").unwrap_or("unknown").into(),
        effort: flag("--effort").map(String::from),
        trials,
        timeout: Duration::from_secs(timeout),
        program: args.get(end + 1).cloned(),
        args: args.iter().skip(end + 2).cloned().collect(),
        prompt_sweep: None,
        resume: None,
        tuning: false,
        price: None,
        pace: None,
        settings: None,
        max_usd: None,
        context: None,
        first_trial: 1,
    };
    if cfg.program.is_none() {
        crate::run::check_noop_browser(crate::run::noop_browser())?
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let mut transport = s.clone();
    let ts = transport["tasks"].as_array_mut().unwrap();
    ts.retain(|t| t["answer_check"]["kind"] != "external-tests");
    if ts.is_empty() {
        return verify(&s);
    }
    // Use the harness's single writable file for JSON responses on roles
    // without a native prompt. Restore the real labels before publication.
    if ts
        .iter()
        .any(|t| t["defects"].is_null() && t["answer_check"]["kind"] != "tests")
    {
        for t in ts {
            if t["defects"].is_array() {
                let prompt = bench::reviewer::prompt(string(t, "role"), t)?;
                t["task"] = json!(prompt.replace("findings.json", "solution.mjs"));
                t["role"] = json!("coder");
                t["snapshot"] = json!("");
                t["language"] = json!("js");
                continue;
            }
            t["role"] = json!("coder");
            t["snapshot"] = json!("");
            t["language"] = json!("js");
            let format = match string(&t["answer_check"], "kind") {
                "gold-set" => "array of strings with file:, function: and test: prefixes",
                "computed" => "array naming parameters, return and exceptions",
                "similarity" => "JSON string containing the function",
                _ => "JSON value",
            };
            t["task"] = json!(format!(
                "{}\n{} {}\n{}\n{}\nWrite only the answer as a {format} in solution.mjs.",
                string(t, "task"),
                string(t, "repo"),
                string(t, "base_commit"),
                string(t, "context"),
                string(t, "diff")
            ));
        }
        transport["role"] = json!("coder");
    }
    if transport["role"] == "coder" {
        transport["template"] = json!("T1-v1")
    }
    let mut usages = BTreeMap::new();
    let mut scores = BTreeMap::new();
    let mut d = bench::batch(
        &cfg,
        &transport,
        now,
        |req, cwd| {
            let id = req.run_id.clone();
            let log = req.log_dir.join("stdout.log");
            let out = crate::run::execute_in(req, &mut bench::Adapter(cwd), cwd)?;
            let mut usage = bench::bounded(&cwd.join("usage.json"))
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            if let Ok(text) = bench::bounded(&log) {
                for event in text
                    .lines()
                    .rev()
                    .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                {
                    if event["payload"]["type"] == "token_count" || event["usage"].is_object() {
                        for k in ["usage", "payload"] {
                            if usage[k].is_null() {
                                usage[k] = event[k].clone()
                            }
                        }
                        break;
                    }
                }
            }
            usages.insert(id, usage);
            Ok(out)
        },
        |logs, t, code| {
            if t["answer_check"]["kind"] == "tests" {
                let after = bench::grade(logs, t, code, bench::success)?;
                if t["role"] == "tester" {
                    return Ok(after);
                }
                let undo = logs.join("undo");
                fs::create_dir(&undo)?;
                return Ok(checks::tests(
                    after,
                    bench::grade(&undo, t, string(t, "snapshot"), bench::success)?,
                    true,
                ));
            }
            let a = serde_json::from_str(code).unwrap_or(Value::Null);
            let score = checks::grade(t, &a)?;
            let pass = score["pass"] == true;
            scores.insert(logs.file_name().ok_or_else(invalid)?.to_owned(), score);
            Ok(pass)
        },
    )?;
    for k in ["role", "template"] {
        d[k] = s[k].clone()
    }
    d["suite_hash"] = json!(bench::suite_hash(&s));
    tag(&mut d, &s)?;
    for a in d["attempts"].as_array_mut().unwrap() {
        if let Some(score) = scores.remove(&OsString::from(string(a, "run_id"))) {
            a["score"] = score
        }
        let usage = usages.get(string(a, "run_id")).unwrap_or(&Value::Null);
        difficulty::usage(a, usage, &cfg.agent);
    }
    write(
        &cfg.root
            .join(format!("bench-{}-{}", now.as_nanos(), std::process::id()))
            .join("result.json"),
        &d,
    )?;
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tag_valid_updates_attempts() {
        let mut doc = json!({
            "suite_hash": "abc",
            "role": "coder",
            "attempts": [
                {"task": "t1", "run_id": "r1", "pass": true}
            ]
        });
        let suite = json!({
            "suite": "book-test",
            "role": "coder",
            "tasks": [
                {"id": "t1", "type": "unit", "scope": "func", "split": "train", "source": "src", "answer_check": {"kind": "tests"}, "role": "coder", "language": "rust"}
            ]
        });
        // suite_hash must match
        let hash = crate::bench::suite_hash(&suite);
        doc["suite_hash"] = json!(hash);
        let res = tag(&mut doc, &suite);
        assert!(res.is_ok());
        let attempt = &doc["attempts"][0];
        assert_eq!(attempt["item"]["type"], "unit");
        assert_eq!(attempt["answer_check"], "tests");
        assert_eq!(attempt["role"], "coder");
        assert_eq!(attempt["language"], "rust");
    }

    #[test]
    fn tag_missing_attempts_returns_error() {
        let mut doc = json!({
            "suite_hash": "abc",
            "role": "coder"
        });
        let suite = json!({
            "suite": "book-test",
            "role": "coder",
            "tasks": []
        });
        let hash = crate::bench::suite_hash(&suite);
        doc["suite_hash"] = json!(hash);
        let res = tag(&mut doc, &suite);
        assert!(res.is_err());
    }

    #[test]
    fn tag_missing_tasks_array_returns_error() {
        let mut doc = json!({
            "suite_hash": "abc",
            "role": "coder",
            "attempts": [{"task": "t1", "run_id": "r1", "pass": true}]
        });
        let suite = json!({
            "suite": "book-test",
            "role": "coder"
            // tasks missing
        });
        let hash = crate::bench::suite_hash(&suite);
        doc["suite_hash"] = json!(hash);
        let res = tag(&mut doc, &suite);
        assert!(res.is_err());
    }

    #[test]
    fn verify_valid_returns_summary() {
        let suite = json!({
            "suite": "book-test",
            "role": "coder",
            "tasks": [
                {"id": "t1", "answer_check": {"kind": "gold-set"}, "gold": ["a"], "defects": null}
            ]
        });
        let res = verify(&suite);
        assert!(res.is_ok());
        let out = res.unwrap();
        assert_eq!(out["suite"], "book-test");
        assert_eq!(out["role"], "coder");
        assert!(out["tasks"].is_array());
    }

    #[test]
    fn verify_missing_tasks_array_returns_error() {
        let suite = json!({
            "suite": "book-test",
            "role": "coder"
            // tasks missing
        });
        let res = verify(&suite);
        assert!(res.is_err());
    }
}
