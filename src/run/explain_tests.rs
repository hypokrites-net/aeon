// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use crate::scratch::test_dir;
use std::fs;

const REFUSED: &str = "jetski: a tool required the \"command\" permission that headless mode cannot prompt for, so it was auto-denied.";

fn state(name: &str, rows: &[Value]) -> crate::scratch::Scratch {
    let root = test_dir(name);
    fs::create_dir_all(crate::store::ledger_dir(&root)).unwrap();
    let rows: String = rows.iter().map(|r| format!("{r}\n")).collect();
    fs::write(crate::store::records_file(&root), rows).unwrap();
    root
}

#[test]
fn a_full_record_is_explained_in_plain_words() {
    let root = state(
        "explain-full",
        &[json!({"event":"end","run_id":"r","agent":"Gemini-AG",
        "task":"T1::P","role":"code","model_asked":"m","effort_asked":"high","cli":"agy","exit":0,
        "duration_s":12,"output_bytes":200,"files_changed":0,"prompt":{"path":"b.md"},
        "command":["agy","-p","[prompt 1, 9 bytes]"],"cause":"permission","cause_line":REFUSED,
        "ts":"2026-01-01T00:00:00Z"})],
    );
    let doc = explain(&root, "r").unwrap();
    assert_eq!(
        (&doc["cause"], &doc["fault"]),
        (&json!("permission"), &json!("setup"))
    );
    assert_eq!(doc["asked"]["model_asked"], "m");
    assert_eq!(doc["happened"]["files_changed"], 0);
    assert_eq!(doc["left_out"], "setup: cause permission");
    let said = text(&doc);
    for part in [
        "What was asked",
        "agent: Gemini-AG",
        "prompt: b.md",
        "What happened",
        "exit code: 0",
        "Likely cause: permission",
        REFUSED,
        "Fault: the setup, not the model",
        "Next: Allow the tool",
        "Counts in no figure",
        "Not kept for this run:",
        "cli_version",
    ] {
        assert!(said.contains(part), "{part} in\n{said}");
    }
}

#[test]
fn an_old_record_says_what_was_not_kept() {
    let root = state(
        "explain-old",
        &[
            json!({"event":"start","run_id":"r","agent":"Codex","ts":"2026-01-01T00:00:00Z"}),
            json!({"event":"end","run_id":"r","exit":0,"ts":"2026-01-01T00:01:00Z"}),
            json!({"event":"start","run_id":"open","agent":"Codex","ts":"2026-01-01T00:00:00Z"}),
            json!({"event":"end","run_id":"done","agent":"Codex","exit":0}),
            json!({"event":"outcome","run_id":"done","result":"landed"}),
        ],
    );
    let doc = explain(&root, "r").unwrap();
    assert_eq!(doc["cause"], "unknown", "exit 0 alone is no success");
    let missing = doc["not_kept"].as_array().unwrap();
    for field in [
        "stdout_tail",
        "command",
        "model_asked",
        "files_changed",
        "task",
    ] {
        assert!(missing.contains(&json!(field)), "{field}");
    }
    assert!(!missing.contains(&json!("agent")) && !missing.contains(&json!("exit")));
    assert_eq!(
        explain(&root, "open").unwrap()["line"],
        "no end was recorded"
    );
    assert_eq!(explain(&root, "done").unwrap()["cause"], "ok");
    assert_eq!(
        explain(&root, "none").unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
}

#[test]
fn an_old_benchmark_attempt_is_explained_from_its_log() {
    let root = state("explain-bench", &[]);
    let dir = crate::store::bench(&root).join("bench-1-2");
    fs::create_dir_all(dir.join("bench-1-2-a-1")).unwrap();
    fs::write(
        dir.join("bench-1-2-a-1/stderr.log"),
        format!("TOKEN=abc\n{REFUSED}\n"),
    )
    .unwrap();
    let doc = json!({"agent":"Gemini-AG","model":"m","timestamp":1,"attempts":[
        {"run_id":"bench-1-2-a-1","task":"a","exit":0,"empty_diff":true,"pass":false,"wall_minutes":0.5}]});
    fs::write(dir.join("result.json"), doc.to_string()).unwrap();
    let doc = explain(&root, "bench-1-2-a-1").unwrap();
    assert_eq!(doc["cause"], "permission");
    assert_eq!(doc["line"], REFUSED);
    assert_eq!(doc["asked"]["agent"], "Gemini-AG");
    assert_eq!(doc["happened"]["duration_s"], 30.);
    assert!(
        !doc.to_string().contains("abc"),
        "a secret in an old log is blanked"
    );
}

#[test]
fn what_a_correction_or_a_strike_says_of_the_fault_holds() {
    let root = state(
        "explain-corrected",
        &[
            json!({"event":"end","run_id":"r","agent":"Codex","exit":1}),
            json!({"event":"correction","run_id":"r","failure_kind":"harness-startup"}),
            json!({"event":"end","run_id":"s","agent":"Codex","exit":1}),
            json!({"event":"strike","run_id":"s","fault":"record","reason":"twice"}),
        ],
    );
    let doc = explain(&root, "r").unwrap();
    assert_eq!(
        (&doc["cause"], &doc["fault"]),
        (&json!("setup"), &json!("setup"))
    );
    assert_eq!(doc["line"], "its correction says harness-startup");
    let doc = explain(&root, "s").unwrap();
    assert_eq!(
        (&doc["cause"], &doc["fault"]),
        (&json!("failed"), &json!("record"))
    );
    assert!(text(&doc).contains("Counts in no figure: record: twice"));
}
