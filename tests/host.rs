// SPDX-License-Identifier: BSD-3-Clause
//! The built program names the computer in what it records.
use serde_json::Value;
use std::path::Path;
use std::process::Command;

fn program(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_aeon"));
    command
        .args(args)
        .env("AEON_HISTORY_DIR", root)
        .env("AEON_HOME", root)
        // No settings of the account that runs the test, and none of the
        // logs that its tools left.
        .envs(["USERPROFILE", "HOME"].map(|home| (home, root)))
        .envs(["CODEX_HOME", "CLAUDE_CONFIG_DIR", "GEMINI_CLI_HOME"].map(|home| (home, root)))
        .env_remove("AEON_RUN_ID")
        .env_remove("AEON_FEEDBACK_AGENT");
    command
}

fn aeon(root: &Path, args: &[&str]) -> String {
    let out = program(root, args).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?}: {err}");
    String::from_utf8(out.stdout).unwrap()
}

fn json(root: &Path, args: &[&str]) -> Value {
    serde_json::from_str(&aeon(root, args)).unwrap()
}

/// The program itself does look into the folder of its user's tools: here a
/// made-up one.
#[test]
fn the_program_reads_what_codex_wrote_at_home() {
    let dir = aeon::scratch::test_dir("host-codex");
    let sessions = dir.join("sessions");
    std::fs::create_dir(&sessions).unwrap();
    let line = r#"{"timestamp":"2026-12-18T01:00:00Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":19,"window_minutes":10080,"resets_at":32472144000}}}}"#;
    std::fs::write(sessions.join("rollout-a.jsonl"), format!("{line}\n")).unwrap();
    let rows = json(&dir, &["quota", "--json"]);
    let row = &rows[0];
    assert_eq!(
        (&row["agent"], row["used_pct"].as_f64()),
        (&Value::from("Codex"), Some(19.))
    );
}

/// The marks of accounts are made by the program itself, and a run may not
/// name any.
#[test]
fn readings_carry_the_mark_of_this_account_and_no_run_names_one() {
    let dir = aeon::scratch::test_dir("host-account");
    let root = &*dir;
    let probe = |pct| {
        let at = ["--resets-at", "2999-01-07T00:00:00Z", "--used-pct", pct];
        let mut args = vec!["record", "probe", "--agent", "Codex", "--window", "weekly"];
        args.extend(at);
        aeon(root, &args);
        let text = std::fs::read_to_string(aeon::store::records_file(root)).unwrap();
        serde_json::from_str::<Value>(text.lines().last().unwrap()).unwrap()
    };
    let first = probe("1");
    let mark = first["os_account"].as_str().unwrap();
    assert!(mark.starts_with("a-") && mark.len() == 8, "{mark}");
    assert!(first.get("account").is_none());
    let list = json(root, &["tools", "--json"]);
    assert_eq!(
        (&list["os_account"], &list["tools"]),
        (&first["os_account"], &Value::Array(vec![]))
    );

    let name = ["tools", "name", "codex", "plus"];
    let mut run = program(root, &name);
    let refused = run.env("AEON_FEEDBACK_AGENT", "Codex").output().unwrap();
    assert!(!refused.status.success());
    let why = String::from_utf8_lossy(&refused.stderr).into_owned();
    assert!(why.contains("inside a run"), "{why}");
    assert!(probe("2").get("account").is_none());
    aeon(root, &name);
    let named = probe("3");
    assert_eq!(
        (&named["account"], &named["os_account"]),
        (&Value::from("plus"), &first["os_account"])
    );
}

/// Every text in the parts, without the reasons for those that are missing.
fn texts(value: &Value) -> Vec<&str> {
    match value {
        Value::String(text) => vec![text],
        Value::Array(all) => all.iter().flat_map(texts).collect(),
        Value::Object(all) => all
            .iter()
            .filter(|(key, _)| *key != "missing")
            .flat_map(|(_, value)| texts(value))
            .collect(),
        _ => Vec::new(),
    }
}

#[test]
fn records_name_this_computer_and_keep_nothing_private() {
    let dir = aeon::scratch::test_dir("host");
    let root = &*dir;
    let probe = |pct| {
        let at = ["--resets-at", "2999-01-07T00:00:00Z", "--used-pct", pct];
        let mut args = vec!["record", "probe", "--agent", "Codex", "--window", "weekly"];
        args.extend(at);
        aeon(root, &args);
    };
    probe("1");
    probe("2");
    let host = json(root, &["host", "show", "--json"]);
    assert_eq!(host["here"], true);
    assert_eq!(host["revisions"].as_array().unwrap().len(), 1);
    aeon(root, &["host", "name", "Test-Desk"]);
    probe("3");
    let host = json(root, &["host", "show", "--json"]);
    assert_eq!(
        (&host["id"], host["names"].as_array().unwrap().len()),
        (&Value::from("Test-Desk"), 2)
    );
    let text = std::fs::read_to_string(aeon::store::records_file(root)).unwrap();
    let rows: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let probes: Vec<_> = rows.iter().filter(|e| e["event"] == "probe").collect();
    assert_eq!(probes.len(), 3);
    assert!(probes.iter().all(|e| e["host_id"].is_string()), "{text}");
    assert_eq!(probes[2]["host_id"], "Test-Desk#2");
    let verify = json(root, &["ledger", "verify", "--json"]);
    assert_eq!(
        (&verify["state"], &verify["no_host"]),
        (&Value::from("whole"), &Value::from(0))
    );
    assert!(aeon(root, &["ledger", "verify"]).contains("hosts: Test-Desk; "));

    let mut names = Vec::new();
    for name in ["COMPUTERNAME", "HOSTNAME", "USERNAME", "USER"] {
        names.extend(std::env::var(name).ok().filter(|name| name.len() > 3));
    }
    for revision in host["revisions"].as_array().unwrap() {
        for part in texts(&revision["hardware"]) {
            let low = part.to_lowercase();
            for name in &names {
                assert!(!low.contains(&name.to_lowercase()), "{part} has {name}");
            }
        }
    }
}
