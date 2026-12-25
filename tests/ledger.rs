// SPDX-License-Identifier: BSD-3-Clause
use aeon::ledger::{self, Replay};
use serde_json::json;

const WEEK: &[u8] = include_bytes!("fixtures/ledger.jsonl");
const LATE: &[u8] = include_bytes!("fixtures/late.jsonl");

fn joined() -> ledger::Ledger {
    let mut replay = Replay::default();
    replay.append(WEEK).unwrap();
    replay.append(LATE).unwrap();
    replay.finish()
}

#[test]
fn corrections_replace_named_end_fields_in_order() {
    let ledger = joined();
    let end = &ledger.runs["sample"]["end"];
    assert_eq!(end["tokens"]["in"], 20);
    assert_eq!(end["files"], 2);
    assert_eq!(end["exit"], 0);
    assert_eq!(end["ts"], "2026-01-01T01:00:00Z");
    assert!(end.get("replaces").is_none());
}

#[test]
fn latest_verdict_and_landing_join_across_manifests() {
    let ledger = joined();
    assert_eq!(ledger.runs.len(), 2);
    let run = &ledger.runs["sample"];
    assert_eq!(run["verdict"]["verdict"], "done");
    assert_eq!(run["verdict"]["check"], "pass");
    assert_eq!(run["verdict"]["outcome"], "changed");
    let outcome = &run["outcome"];
    assert_eq!(outcome["result"], "landed");
    assert_eq!(outcome["commit"], "abc1234");
    assert_eq!(outcome["fix_of"], "earlier");
    assert_eq!(outcome["undo_checked"], 2);
    assert_eq!(outcome["undo_survived"], 0);
    assert_eq!(ledger.runs["review"]["start"]["role"], "review");
    assert_eq!(ledger.runs["review"]["end"]["serves"], json!(["sample"]));
}

#[test]
fn skips_bad_and_unknown_lines_and_retains_balances() {
    let ledger = ledger::read(WEEK).unwrap();
    assert_eq!((ledger.malformed, ledger.unknown), (1, 1));
    assert_eq!(ledger.balances["DeepSeek-OR"][0]["cost_usd"], 0.2);
    assert!(ledger.probes.is_empty());
    assert!(!ledger.runs["sample"].contains_key("outcome"));
}

#[test]
fn pools_keep_independent_latest_observations() {
    let ledger = ledger::read(&include_bytes!("fixtures/probes.jsonl")[..]).unwrap();
    assert_eq!(ledger.probes.len(), 4);
    let output = ledger.to_json();
    let series = |agent: &str, window: &str, reset: &str| {
        output["probes"][agent]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["window"] == window && p["resets_at"] == reset)
            .unwrap()["readings"]
            .as_array()
            .unwrap()
    };
    let first = series("Gemini-AG", "weekly", "2026-01-08T00:00:00Z");
    assert_eq!(first.len(), 2);
    assert_eq!(first.last().unwrap()["used_pct"], 30);
    assert_eq!(
        series("Gemini-GPT", "weekly", "2026-01-05T00:00:00Z")
            .last()
            .unwrap()["used_pct"],
        71
    );
    assert_eq!(
        series("Gemini-AG", "weekly", "2026-01-15T00:00:00Z")[0]["used_pct"],
        1
    );
}

#[test]
fn damaged_records_do_not_hide_a_later_start_or_close_it_in_error() {
    let mut data = vec![b'x'; 2_000_000];
    data.extend_from_slice(b"\n\xff\n");
    data.extend_from_slice(
        br#"{"event":"end"}
{"event":"probe","agent":"X","window":"weekly","used_pct":"bad"}
{"event":"balance","agent":"X","usd_used":"bad"}
{"event":"correct","run_id":"r","exit":0,"tokens":"bad"}
{"event":"correction","replaces":"r","files":5}
{"event":"start","run_id":"r"}"#,
    );
    let ledger = ledger::read(data.as_slice()).unwrap();
    assert_eq!(ledger.malformed, 6);
    assert_eq!(ledger.runs["r"]["start"]["files"], 5);
    assert!(!ledger.runs["r"].contains_key("end"));
    data.extend_from_slice(
        br#"
{"event":"correct","run_id":"r","exit":1}"#,
    );
    let ledger = ledger::read(data.as_slice()).unwrap();
    assert_eq!(ledger.runs["r"]["end"]["exit"], 1);
}

/// The ledger and the reports have one table of names.
#[test]
fn an_agent_in_two_spellings_is_one_in_the_ledger() {
    let input = r#"{"event":"start","run_id":"x","agent":"Grok CLI"}
{"event":"balance","agent":"deepseek","cost_usd":1}
{"event":"balance","agent":"DeepSeek-OR","cost_usd":2}"#;
    let doc = ledger::read(input.as_bytes()).unwrap().to_json();
    assert_eq!(doc["runs"]["x"]["start"]["agent"], "Grok");
    assert_eq!(doc["balances"]["DeepSeek-OR"].as_array().unwrap().len(), 2);
}

#[test]
fn gemini_gpt_mixed_ledger() {
    let input = r#"{"event":"start","run_id":"x","agent":"Gemini-AG (Claude/GPT)"}
{"event":"end","run_id":"x","agent":"Gemini-GPT"}
{"event":"balance","agent":"Gemini-AG (Claude/GPT)","cost_usd":1}
{"event":"balance","agent":"Gemini-GPT","cost_usd":2}"#;
    let doc = ledger::read(input.as_bytes()).unwrap().to_json();
    for stage in ["start", "end"] {
        assert_eq!(doc["runs"]["x"][stage]["agent"], "Gemini-GPT");
    }
    assert_eq!(doc["balances"]["Gemini-GPT"].as_array().unwrap().len(), 2);
    assert!(!doc.to_string().contains("Claude/GPT"));
}
