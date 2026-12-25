// SPDX-License-Identifier: BSD-3-Clause
use super::*;

fn examples() -> Vec<Value> {
    include_str!("../../../bench/book/README.md")
        .lines()
        .filter(|l| l.starts_with("{\"id\":"))
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn examples_cover_all_roles_and_split_one_domain_by_role() {
    let mut tasks = examples()
        .iter()
        .map(|r| candidate(r).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(tasks.len(), 4);
    for t in &tasks[2..] {
        prove(t, |_, _| panic!("finding graders never start processes")).unwrap();
        let mut leaked = t.clone();
        leaked["task"] = json!(format!("{} {}", t["task"], t["defects"]));
        assert!(candidate(&leaked).unwrap_err().contains("exposed"));
    }
    tasks.truncate(2);
    let suite = domain_suite("arithmetic", tasks);
    let parts = batches(suite).unwrap();
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0]["role"], "coder");
    assert_eq!(parts[1]["role"], "tester");
    let mut tester = parts[1]["tasks"][0].clone();
    tester["defect"] = json!("let clock = std::time::Instant::now();");
    assert_eq!(candidate(&tester).unwrap_err(), "clock");
}

#[test]
fn vet_every_input_before_grading() {
    let coder = examples().remove(0);
    for (ptr, value, reason) in [
        ("/wrong", json!(["a", "b"]), "wrong"),
        ("/wrong/1", coder["wrong"][2].clone(), "duplicate"),
        ("/wrong/2", json!("import socket"), "network"),
        (
            "/wrong/2",
            json!("def gap(a,b): return sys.argv"),
            "test-specific",
        ),
        ("/snapshot", json!("import random"), "random input"),
        ("/files/delta.py", json!("import tkinter"), "display"),
        ("/answer_files/delta.py", json!("import time"), "clock"),
        ("/answer_files", json!({"other.py":"pass"}), "outside"),
        ("/files", json!({"Solution.py":"pass"}), "unsafe"),
        ("/files", json!({"../escape.py":"pass"}), "unsafe"),
        ("/author/date", json!("2026-02-31"), "author"),
        ("/why_hard", json!("One. Two."), "one sentence"),
        ("/domain", json!("../bad"), "domain"),
        ("/size", json!("medium"), "size"),
        ("/checks/1", json!("import urllib"), "network"),
        ("/task", json!("Tip: assert gap(7, 2) == 5"), "exposed"),
        ("/task", coder["why_hard"].clone(), "exposed"),
        (
            "/task",
            coder["answer_files"]["delta.py"].clone(),
            "exposed",
        ),
        ("/example", coder["checks"][1].clone(), "exposed"),
    ] {
        let mut bad = coder.clone();
        *bad.pointer_mut(ptr).unwrap() = value;
        let error = candidate(&bad).unwrap_err();
        assert!(error.contains(reason), "{ptr}: {error}");
    }
}

#[test]
fn checks_too_short_to_search_for_alone_are_searched_for_together() {
    let mut bad = examples().remove(0);
    bad["checks"] = json!(["x = 1", "y = 2"]);
    assert!(candidate(&bad).is_ok());
    bad["task"] = json!("Afterwards x = 1\ny = 2 holds.");
    assert_eq!(candidate(&bad).unwrap_err(), "hidden checks exposed");
}

#[test]
fn three_references_snapshot_and_every_wrong_must_be_proved() {
    let t = candidate(&examples()[0]).unwrap();
    for (flip, expected) in [
        (None, None),
        (Some(3), Some("reference")),
        (Some(4), Some("snapshot")),
        (Some(7), Some("wrong answer 3")),
    ] {
        let mut n = 0;
        let result = prove(&t, |_, cwd| {
            if cwd.join("test_solution.py").exists() {
                return Ok(true);
            }
            assert!(
                fs::read_to_string(cwd.join("main.py"))?.contains(t["checks"][0].as_str().unwrap())
            );
            n += 1;
            let fixed = fs::read_to_string(cwd.join("delta.py"))? == t["answer_files"]["delta.py"];
            assert_eq!(fixed, n <= 3);
            let pass = fixed ^ (flip == Some(n));
            if pass {
                fs::write(cwd.join("passed"), "ok")?
            }
            Ok(pass)
        });
        match expected {
            None => {
                result.unwrap();
                assert_eq!(n, 7);
            }
            Some(reason) => assert!(result.unwrap_err().contains(reason)),
        }
    }
}

#[test]
fn wrong_code_must_compile_before_it_can_count_as_a_failure() {
    let mut row = examples().remove(0);
    row["language"] = json!("rust");
    row["snapshot"] = json!("fn gap(a:i32,b:i32)->i32 {a-b}");
    row["answer"] = json!("fn gap(a:i32,b:i32)->i32 {(a-b).abs()}");
    row["checks"] = json!(["assert_eq!(gap(-1,2),3);"]);
    row["wrong"] = json!([
        "fn gap() { bad }",
        "fn gap(a:i32,b:i32)->i32 {a+b}",
        "fn gap(a:i32,b:i32)->i32 {b-a}"
    ]);
    for k in ["files", "answer_files", "example"] {
        row.as_object_mut().unwrap().remove(k);
    }
    let t = candidate(&row).unwrap();
    let error = prove(&t, |cmd, cwd| {
        let src = fs::read_to_string(cwd.join("solution.rs"))?;
        if cmd.get_program() == "rustc" {
            return Ok(src != t["wrong"][0]);
        }
        fs::write(cwd.join("passed"), "ok")?;
        Ok(src == t["answer"])
    })
    .unwrap_err();
    assert!(
        error.contains("wrong answer 1 grader: compilation failed"),
        "{error}"
    );
}

#[test]
fn private_material_never_reaches_the_work_folder_and_undo_restores_modules() -> io::Result<()> {
    use std::time::Duration;
    let tmp = crate::scratch::test_dir("own-run");
    let cfg = bench::Config {
        root: tmp.clone(),
        agent: "fixture".into(),
        model: "gpt-6".into(),
        provider: "unknown".into(),
        program: Some("adapter".into()),
        args: vec![],
        trials: 1,
        timeout: Duration::from_secs(10),
        prompt_sweep: None,
        effort: None,
        resume: None,
        tuning: false,
        price: None,
        answer_limit: None,
        pace: None,
        settings: None,
        max_usd: None,
        context: None,
        first_trial: 1,
    };
    let mut t = candidate(&examples()[0]).unwrap();
    t["author"]["model"] = json!("gpt-4");
    let s = domain_suite("arithmetic", vec![t.clone()]);
    let mut checks = 0;
    let doc = bench::batch(
        &cfg,
        &s,
        Duration::from_nanos(1866),
        |req, cwd| {
            let mut public = req.args.last().unwrap().to_string_lossy().into_owned();
            for f in fs::read_dir(cwd)? {
                public.push_str(&fs::read_to_string(f?.path())?);
            }
            for secret in [
                &t["why_hard"],
                &t["answer_files"]["delta.py"],
                &t["checks"][0],
                &t["wrong"][0],
            ] {
                assert!(!public.contains(secret.as_str().unwrap()));
            }
            assert!(public.contains(string(&t, "example")));
            fs::write(cwd.join("delta.py"), string(&t["answer_files"], "delta.py"))?;
            Ok(crate::run::RunOutcome {
                spawn_failed: false,
                first_output_ms: None,
                stalled: false,
                stopped: false,
                timed_out: false,
                exit_code: 0,
                acceptance: None,
                tui: false,
                browser: false,
asleep: false,
            })
        },
        |logs, task, code| {
            grade(logs, task, code, |_, cwd| {
                if cwd.join("test_solution.py").exists() {
                    return Ok(true);
                }
                checks += 1;
                let helper = fs::read_to_string(cwd.join("delta.py"))?;
                if checks == 1 {
                    assert_eq!(helper, t["answer_files"]["delta.py"]);
                    fs::write(cwd.join("passed"), "ok")?;
                    Ok(true)
                } else {
                    assert_eq!(helper, t["files"]["delta.py"]);
                    Ok(false)
                }
            })
        },
    )?;
    assert_eq!(checks, 2);
    assert_eq!(doc["attempts"][0]["pass"], true);
    assert_eq!(doc["ranked"], false);
    assert_eq!(doc["attempts"][0]["author"], t["author"]);
    assert_eq!(
        results::pilot(&tmp)?["suites"]["own-arithmetic"]["too_easy"],
        json!(["gap"])
    );
    Ok(())
}
