// SPDX-License-Identifier: BSD-3-Clause
use aeon::sessions::{Claude, Codex, DeepSeek, GeminiCli, SessionAdapter};
use serde_json::json;
use std::path::Path;

const HOME: &str = "tests/fixtures/codex-v1";

const DEEPSEEK: &str = "tests/fixtures/deepseek-v1";

#[test]
fn deepseek_dispatch_splits_cache_and_skips_torn_turn() {
    let report = DeepSeek.scan(Path::new(DEEPSEEK), None).unwrap().to_json();
    assert_eq!(report["malformed"], 2);
    assert_eq!(report["unknown"], 2);
    let sessions = report["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    let a = &sessions[0];
    assert_eq!(a["run_id"], "run-a");
    assert_eq!(a["model"], "openrouter/deepseek/deepseek-v4.1-flash");
    assert_eq!(a["turns"].as_array().unwrap().len(), 2);
    assert_eq!(a["turns"][0]["usage"]["input_tokens"], 900);
    assert_eq!(a["turns"][1]["usage"]["cost_usd"], 0.014);
    assert_eq!(
        a["usage"],
        json!({
            "input_tokens":1300, "cached_input_tokens":700, "output_tokens":125,
            "reasoning_output_tokens":"unsupported", "cost_usd":0.026,
            "prompt_tokens":2000, "rounded":true
        })
    );
    assert_eq!(sessions[1]["run_id"], "run-b");
    assert_eq!(sessions[1]["usage"]["output_tokens"], 11000);
    assert_eq!(sessions[1]["usage"]["cached_input_tokens"], "unsupported");
}

#[test]
fn deepseek_history_separates_chats_without_inventing_cost() {
    let home = Path::new(DEEPSEEK).join("chat");
    let report = DeepSeek.scan(&home, None).unwrap().to_json();
    let chats = &report["sessions"];
    assert_eq!(chats[0]["usage"]["cost_usd"], "unsupported");
    assert_eq!(chats[0]["usage"]["input_tokens"], "unsupported");
    assert_eq!(chats[0]["usage"]["prompt_tokens"], 750);
    assert_eq!(chats[1]["usage"]["input_tokens"], 500);
    assert_eq!(chats[1]["run_id"], "unsupported");
}

#[test]
fn deepseek_analytics_prefers_exact_counts_and_filters_cost() {
    let home = Path::new(DEEPSEEK).join("worktree");
    let scan = |since| DeepSeek.scan(&home, since).unwrap().to_json();
    let report = scan(None);
    assert_eq!(report["malformed"], 1);
    assert_eq!(report["unknown"], 1);
    assert_eq!(report["sessions"].as_array().unwrap().len(), 1);
    let session = &report["sessions"][0];
    assert_eq!(session["turns"][0]["usage"]["prompt_tokens"], 1219);
    assert_eq!(session["usage"]["output_tokens"], 80);
    assert_eq!(session["usage"]["cost_usd"], 0.005);
    let filtered = scan(Some("2026-01-01T00:00:00Z".parse().unwrap()));
    let usage = &filtered["sessions"][0]["usage"];
    assert_eq!(usage["cost_usd"], 0.002);
    assert_eq!(usage["prompt_tokens"], 1081);
    assert_eq!(usage["cached_input_tokens"], "unsupported");
    let later = scan(Some("2026-01-01T00:00:01Z".parse().unwrap()));
    assert_eq!(later["sessions"], json!([]));
}

#[test]
fn totals_difference_snapshots_and_split_cache() {
    let report = Codex.scan(Path::new(HOME), None).unwrap().to_json();
    assert_eq!(report["sessions"].as_array().unwrap().len(), 2);
    let a = &report["sessions"][0];
    assert_eq!(a["session_id"], "session-a");
    assert_eq!(a["run_id"], "run-a");
    assert_eq!(a["model"], "model-a");
    assert_eq!(a["turns"].as_array().unwrap().len(), 2);
    assert_eq!(
        a["turns"][0]["usage"],
        json!({"input_tokens":50,"cached_input_tokens":70,"output_tokens":15,"reasoning_output_tokens":5})
    );
    assert_eq!(a["turns"][1]["usage"]["input_tokens"], 40);
    assert_eq!(
        a["usage"],
        json!({"input_tokens":90,"cached_input_tokens":80,"output_tokens":23,"reasoning_output_tokens":7})
    );
}

#[test]
fn torn_and_unknown_lines_are_counted_separately() {
    let report = Codex.scan(Path::new(HOME), None).unwrap();
    assert_eq!(report.malformed, 1);
    assert_eq!(report.unknown, 1);
}

#[test]
fn last_only_preserves_missing_fields() {
    let report = Codex.scan(Path::new(HOME), None).unwrap().to_json();
    let b = &report["sessions"][1];
    assert_eq!(b["run_id"], "unsupported");
    assert_eq!(b["usage"]["input_tokens"], 9);
    assert_eq!(b["usage"]["reasoning_output_tokens"], "unsupported");
    assert_eq!(
        b["turns"][0]["usage"]["reasoning_output_tokens"],
        "unsupported"
    );
}

#[test]
fn cutoff_keeps_previous_baseline() {
    let report = Codex
        .scan(
            Path::new(HOME),
            Some("2026-01-01T00:00:06Z".parse().unwrap()),
        )
        .unwrap();
    let a = &report.sessions[0];
    assert_eq!(a.turns.len(), 1);
    assert_eq!(a.turns[0].turn_id.as_deref(), Some("two"));
    assert_eq!(a.totals().output_tokens, Some(8));
}

const CLAUDE_HOME: &str = "tests/fixtures/claude-v1";

#[test]
fn claude_counts_each_message_once_and_separates_reads() {
    let report = Claude.scan(Path::new(CLAUDE_HOME), None).unwrap().to_json();
    let sessions = report["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    let a = &sessions[0];
    assert_eq!(a["session_id"], "one");
    assert_eq!(a["run_id"], "run-a");
    assert_eq!(a["model"], "model-a");
    assert_eq!(a["turns"].as_array().unwrap().len(), 2);
    assert_eq!(
        a["turns"][0]["usage"],
        json!({"input_tokens":10,"cached_input_tokens":50,"output_tokens":5,"reasoning_output_tokens":"unsupported"})
    );
    assert_eq!(
        a["usage"],
        json!({"input_tokens":14,"cached_input_tokens":110,"output_tokens":13,"reasoning_output_tokens":"unsupported"})
    );
    assert_eq!(sessions[1]["usage"]["cached_input_tokens"], "unsupported");
    assert_eq!(sessions[1]["usage"]["output_tokens"], 2);
    assert_eq!(sessions[1]["run_id"], "unsupported");
}

#[test]
fn claude_cutoff_is_inclusive_and_torn_tail_is_counted() {
    let report = Claude
        .scan(
            Path::new(CLAUDE_HOME),
            Some("2026-01-01T00:00:02Z".parse().unwrap()),
        )
        .unwrap();
    assert_eq!(report.malformed, 1);
    assert_eq!(report.unknown, 1);
    assert_eq!(report.sessions.len(), 1);
    let session = &report.sessions[0];
    assert_eq!(session.run_id.as_deref(), Some("run-a"));
    assert_eq!(session.turns.len(), 1);
    assert_eq!(session.turns[0].turn_id.as_deref(), Some("msg_b"));
    assert_eq!(session.totals().output_tokens, Some(8));
}

const GROK_HOME: &str = "tests/fixtures/grok-v1";

#[test]
fn grok_separates_cache_and_sums_turns_once() {
    let report = aeon::sessions::Grok
        .scan(Path::new(GROK_HOME), None)
        .unwrap()
        .to_json();
    let session = &report["sessions"][0];
    assert_eq!(session["session_id"], "one");
    assert_eq!(session["run_id"], "unsupported");
    assert_eq!(session["turns"].as_array().unwrap().len(), 2);
    assert_eq!(session["turns"][0]["usage"]["input_tokens"], 30);
    assert_eq!(
        session["usage"],
        serde_json::json!({
            "input_tokens":40,"cached_input_tokens":60,"output_tokens":24,"reasoning_output_tokens":9
        })
    );
}

#[test]
fn grok_cutoff_keeps_boundary_and_counts_torn_tail() {
    let since = "2026-01-01T00:00:04.123Z".parse().unwrap();
    let report = aeon::sessions::Grok
        .scan(Path::new(GROK_HOME), Some(since))
        .unwrap();
    assert_eq!((report.malformed, report.unknown), (1, 1));
    assert_eq!(report.sessions.len(), 1);
    let session = &report.sessions[0];
    assert_eq!(session.turns.len(), 1);
    assert_eq!(session.turns[0].turn_id.as_deref(), Some("2"));
    assert_eq!(session.totals().input_tokens, Some(10));
    assert_eq!(
        session.span.as_ref().unwrap().start.unwrap().timestamp(),
        1767225600
    );
}

#[test]
fn grok_events_without_usage_preserve_session_metadata() {
    let report = aeon::sessions::Grok
        .scan(Path::new(GROK_HOME), None)
        .unwrap()
        .to_json();
    let session = &report["sessions"][1];
    assert_eq!(session["session_id"], "two");
    assert_eq!(session["model"], "grok-4.7-build");
    assert_eq!(session["start"], "2026-01-01T00:00:00Z");
    assert_eq!(session["end"], "2026-01-01T00:00:01Z");
    for key in [
        "input_tokens",
        "cached_input_tokens",
        "output_tokens",
        "reasoning_output_tokens",
    ] {
        assert_eq!(session["usage"][key], "unsupported");
        assert_eq!(session["turns"][0]["usage"][key], "unsupported");
    }
}

fn gemini(since: Option<&str>) -> serde_json::Value {
    aeon::sessions::GeminiAg
        .scan(
            Path::new("tests/fixtures/gemini-ag-v1"),
            since.map(|s| s.parse().unwrap()),
        )
        .unwrap()
        .to_json()
}

#[test]
fn gemini_dispatch_preserves_only_recorded_totals() {
    let report = gemini(None);
    assert_eq!(report["malformed"], 1);
    assert_eq!(report["unknown"], 1);
    let runs = report["sessions"].as_array().unwrap();
    assert_eq!(runs.len(), 3);
    assert_eq!(runs[0]["run_id"], "a");
    assert_eq!(runs[0]["model"], "example");
    assert_eq!(runs[0]["turns"], "unsupported");
    assert_eq!(
        runs[0]["usage"],
        json!({"input_tokens":18,"cached_input_tokens":5,"output_tokens":7,"reasoning_output_tokens":"unsupported","prompt_tokens":23})
    );
    assert_eq!(runs[1]["model"], "unsupported");
    assert_eq!(
        runs[1]["usage"],
        json!({"input_tokens":"unsupported","cached_input_tokens":"unsupported","output_tokens":"unsupported","reasoning_output_tokens":"unsupported"})
    );
    assert_eq!(runs[2]["run_id"], "c");
    assert_eq!(runs[2]["usage"]["prompt_tokens"], 40);
    assert_eq!(runs[2]["usage"]["output_tokens"], 9);
    assert_eq!(runs[2]["usage"]["input_tokens"], "unsupported");
}

#[test]
fn gemini_probes_keep_pools_separate_at_cutoff() {
    let report = gemini(Some("2026-01-01T00:00:11Z"));
    assert_eq!(report["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(report["sessions"][0]["run_id"], "b");
    let probes = &report["probes"];
    assert_eq!(probes["Gemini-AG"][0]["used_pct"], 21);
    assert_eq!(probes["Gemini-GPT"][0]["used_pct"], 83);
    assert_eq!(probes["Gemini-GPT"][1]["used_pct"], 85);
    assert!(gemini(Some("2026-01-01T00:00:12Z")).get("probes").is_none());
}

const GEMINI_CLI: &str = "tests/fixtures/gemini-cli-v1";

#[test]
fn gemini_cli_reads_both_versions_and_counts_rotated_messages_once() {
    let report = GeminiCli
        .scan(Path::new(GEMINI_CLI), None)
        .unwrap()
        .to_json();
    assert_eq!(report["malformed"], 1); // truncated last line
    assert_eq!(report["unknown"], 2); // a user row and a version 9 row
    let sessions = report["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    let one = &sessions[0];
    assert_eq!(one["session_id"], "s-one");
    assert_eq!(one["model"], "model-x");
    assert_eq!(one["turns"].as_array().unwrap().len(), 3);
    assert_eq!(
        one["usage"],
        json!({"input_tokens":240,"cached_input_tokens":90,"output_tokens":35,"reasoning_output_tokens":10})
    );
    let two = &sessions[1];
    assert_eq!(
        two["turns"][0]["usage"],
        json!({"input_tokens":200,"cached_input_tokens":300,"output_tokens":60,"reasoning_output_tokens":12})
    );
    // A message without token fields is unknown, and so is any sum over it.
    assert_eq!(two["turns"][1]["usage"]["output_tokens"], "unsupported");
    assert_eq!(two["usage"]["output_tokens"], "unsupported");
    assert_eq!(two["usage"]["input_tokens"], "unsupported");
}

#[test]
fn gemini_cli_cutoff_skips_earlier_messages() {
    let since = Some("2026-01-01T00:00:05Z".parse().unwrap());
    let report = GeminiCli.scan(Path::new(GEMINI_CLI), since).unwrap();
    assert_eq!(report.sessions[0].turns.len(), 2);
    assert_eq!(report.sessions[0].totals().output_tokens, Some(25));
}

#[test]
fn session_spend_sums_the_runs_started_in_the_window() {
    let all = aeon::sessions::session_spend(
        &Codex,
        Path::new(HOME),
        "2025-01-01T00:00:00Z".parse().unwrap(),
        "2027-01-01T00:00:00Z".parse().unwrap(),
    )
    .unwrap();
    // session-a: 90 in + 80 cached + 23 out; session-b's fields add to it.
    assert!(all.0 >= 90 + 80 + 23 && all.1 >= 23, "{all:?}");
    let none = aeon::sessions::session_spend(
        &Codex,
        Path::new(HOME),
        "2027-01-01T00:00:00Z".parse().unwrap(),
        "2027-01-02T00:00:00Z".parse().unwrap(),
    );
    assert_eq!(none, None);
}
