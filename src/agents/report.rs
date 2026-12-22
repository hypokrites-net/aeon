// SPDX-License-Identifier: BSD-3-Clause
//! Single-run totals. Input here is the whole prompt, including cache hits.
//! An absent exit means the log has no terminal status.
use super::{Agent, Client, Entity};
use crate::sessions::{self, Usage};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Default, Debug, PartialEq)]
pub struct RunReport {
    pub tokens_in: Option<u64>,
    pub tokens_out: Option<u64>,
    pub tokens_cached: Option<u64>,
    pub cost_usd: Option<f64>,
    pub exit: Option<String>,
    pub model: Option<String>,
}

impl RunReport {
    fn split(usage: Usage) -> Self {
        Self {
            tokens_in: usage
                .input_tokens
                .zip(usage.cached_input_tokens)
                .and_then(|(a, b)| a.checked_add(b)),
            tokens_cached: usage.cached_input_tokens,
            tokens_out: usage.output_tokens,
            ..Self::default()
        }
    }
}

pub(super) fn parse(agent: &Entity, text: &str) -> Option<RunReport> {
    if text.len() > 8 * 1024 * 1024 {
        return None;
    }
    if let Some(result) = footer(agent, text) {
        return Some(result);
    }
    match agent.client {
        Client::Codex => codex(text),
        Client::Claude => claude(text),
        Client::Grok => sessions::grok_usage(text).map(RunReport::split),
        Client::GeminiAg | Client::GeminiGpt | Client::GeminiCli => gemini(text),
        Client::DeepSeek | Client::Aider => aider(agent, text),
    }
}

// A log may echo an earlier footer. Only use the last complete block.
fn footer(agent: &Entity, text: &str) -> Option<RunReport> {
    let mut active = None;
    let mut last = None;
    let mut offset = 0;
    for raw in text.split_inclusive('\n') {
        let line = raw.trim_end();
        match line {
            "SMF/1" | "---agent-footer---" => active = Some((offset, line == "SMF/1")),
            "END" | "---end-footer---" => {
                if let Some((start, smf)) = active
                    && smf == (line == "END")
                {
                    last = Some((&text[start..offset], smf));
                    active = None;
                }
            }
            _ => {}
        }
        offset += raw.len();
    }
    let (block, smf) = last?;
    if block.len() > 4096 {
        return None;
    }
    let field = |key| {
        block.lines().find_map(|line| {
            let (k, v) = line.split_once(':')?;
            (k == key).then(|| v.trim())
        })
    };
    if let Some(name) = field("agent")
        && !agent.matches(name)
    {
        return None;
    }
    let exit = field(if smf { "status" } else { "exit" })?;
    if exit.is_empty() || exit.len() > 160 || exit.chars().any(char::is_control) {
        return None;
    }
    let mut report = RunReport {
        exit: Some(exit.into()),
        model: field("model").filter(|m| *m != "?").map(String::from),
        ..RunReport::default()
    };
    if smf {
        let mut fields = field("use").unwrap_or_default().split_whitespace();
        let input = fields.next().and_then(|v| v.strip_prefix("in="));
        let output = fields.next().and_then(|v| v.strip_prefix("out="));
        let usd = fields.next().and_then(|v| v.strip_prefix("usd="));
        report.tokens_in = input.and_then(|n| n.parse().ok());
        report.tokens_out = output.and_then(|n| n.parse().ok());
        report.cost_usd = usd
            .and_then(|n| n.parse::<f64>().ok())
            .filter(|n| n.is_finite() && *n >= 0.);
    } else {
        report.tokens_in = field("tokens_in").and_then(|n| n.parse().ok());
        report.tokens_out = field("tokens_out").and_then(|n| n.parse().ok());
    }
    Some(report)
}

fn events(text: &str) -> impl Iterator<Item = Value> + '_ {
    text.lines()
        .filter(|line| line.len() <= 1024 * 1024)
        .filter_map(|line| serde_json::from_str(line).ok())
}

fn codex(text: &str) -> Option<RunReport> {
    let (usage, exit) = sessions::codex_usage(text);
    if usage.is_none() && exit.is_none() {
        return None;
    }
    let usage = usage.unwrap_or_default();
    Some(RunReport {
        tokens_in: usage.input_tokens,
        tokens_out: usage.output_tokens,
        tokens_cached: usage.cached_input_tokens,
        exit: exit.map(str::to_owned),
        ..RunReport::default()
    })
}

fn claude(text: &str) -> Option<RunReport> {
    let mut messages = HashMap::new();
    let mut exit = None;
    for (i, row) in events(text).enumerate() {
        if row["type"] == "result" {
            exit = row["is_error"]
                .as_bool()
                .map(|error| if error { "failed" } else { "ok" }.to_owned());
        }
        let msg = &row["message"];
        if row["type"] == "assistant"
            && let Some(usage) = sessions::claude_usage(&msg["usage"])
        {
            // Later content blocks of the same assistant message replace its counters.
            let id = msg["id"]
                .as_str()
                .or_else(|| row["uuid"].as_str())
                .map(str::to_owned)
                .ok_or(i);
            messages.insert(id, usage);
        }
    }
    let mut result = RunReport::split(messages.into_values().reduce(Usage::combine)?);
    result.exit = exit;
    Some(result)
}

fn gemini(text: &str) -> Option<RunReport> {
    let doc: Value = serde_json::from_str(text).ok()?;
    let models = doc["stats"]["models"].as_object()?;
    if models.is_empty() {
        return None;
    }
    let sum = |key: &str| {
        models
            .values()
            .try_fold(0u64, |n, m| n.checked_add(m["tokens"][key].as_u64()?))
    };
    Some(RunReport {
        tokens_in: sum("prompt"),
        tokens_out: sum("candidates"),
        tokens_cached: sum("cached"),
        exit: (!doc["error"].is_null()).then(|| "failed".into()),
        model: if models.len() == 1 {
            models.keys().next().cloned()
        } else {
            None
        },
        ..RunReport::default()
    })
}

fn aider(agent: &Entity, text: &str) -> Option<RunReport> {
    let mut result = RunReport {
        model: agent.default_model().map(str::to_owned),
        ..RunReport::default()
    };
    let mut found = false;
    let mut cost = Some(0.);
    for line in text.lines() {
        let line = line.trim().trim_start_matches('>').trim_start();
        if let Some(model) = line
            .strip_prefix("Model: ")
            .or_else(|| line.strip_prefix("Main model: "))
        {
            result.model = Some(model.split_whitespace().next()?.into());
        }
        let Some(rest) = line.strip_prefix("Tokens: ") else {
            continue;
        };
        let turn = sessions::aider_turn(rest, None)?;
        let reported = turn.reported?;
        let add = |prev: Option<u64>, n: Option<u64>| if found { prev?.checked_add(n?) } else { n };
        result.tokens_in = add(result.tokens_in, Some(reported.prompt_tokens));
        result.tokens_out = add(result.tokens_out, turn.usage.output_tokens);
        result.tokens_cached = add(result.tokens_cached, turn.usage.cached_input_tokens);
        cost = cost
            .zip(reported.cost_usd)
            .map(|(sum, n)| sum + n)
            .filter(|v| v.is_finite());
        found = true;
    }
    result.cost_usd = cost;
    found.then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::{Capabilities, ModelEntry};
    use serde_json::json;
    use std::sync::Arc;

    const CAP: usize = 8 * 1024 * 1024;

    fn entity(
        name: &str,
        client: Client,
        cli: Option<&'static str>,
        model: Option<&str>,
    ) -> Entity {
        Entity {
            name: name.to_owned(),
            cli,
            process: None,
            client,
            roster: ModelEntry {
                default: model.map(str::to_owned),
                ..ModelEntry::default()
            },
            caps: Arc::new(Capabilities::default()),
        }
    }

    fn codex_agent() -> Entity {
        entity("Codex", Client::Codex, Some("codex"), None)
    }

    fn claude_agent() -> Entity {
        entity("Claude", Client::Claude, Some("claude"), None)
    }

    fn assistant(id: &str, input: u64, creation: u64, read: u64, out: u64) -> String {
        json!({"type": "assistant", "message": {"id": id, "usage": {
            "input_tokens": input,
            "cache_creation_input_tokens": creation,
            "cache_read_input_tokens": read,
            "output_tokens": out,
        }}})
        .to_string()
    }

    // ---- RunReport::split ----

    #[test]
    fn split_adds_cache_hits_to_input() {
        let report = RunReport::split(Usage {
            input_tokens: Some(5),
            cached_input_tokens: Some(7),
            output_tokens: Some(3),
            reasoning_output_tokens: Some(99),
        });
        assert_eq!(
            report,
            RunReport {
                tokens_in: Some(12),
                tokens_out: Some(3),
                tokens_cached: Some(7),
                ..RunReport::default()
            }
        );
    }

    #[test]
    fn split_unknown_or_overflowing_input_is_none() {
        let missing = RunReport::split(Usage {
            input_tokens: Some(5),
            cached_input_tokens: None,
            output_tokens: Some(1),
            reasoning_output_tokens: None,
        });
        assert_eq!(missing.tokens_in, None);
        assert_eq!(missing.tokens_out, Some(1));
        let overflow = RunReport::split(Usage {
            input_tokens: Some(u64::MAX),
            cached_input_tokens: Some(1),
            output_tokens: None,
            reasoning_output_tokens: None,
        });
        assert_eq!(overflow.tokens_in, None);
        assert_eq!(overflow.tokens_cached, Some(1));
        assert_eq!(RunReport::split(Usage::default()), RunReport::default());
    }

    // ---- parse: size cap and dispatch ----

    #[test]
    fn parse_empty_and_garbage_is_none_for_every_client() {
        let clients = [
            Client::Codex,
            Client::Claude,
            Client::Grok,
            Client::GeminiAg,
            Client::GeminiGpt,
            Client::GeminiCli,
            Client::DeepSeek,
            Client::Aider,
        ];
        for client in clients {
            let agent = entity("Any", client, None, None);
            assert_eq!(parse(&agent, ""), None, "{client:?} empty");
            assert_eq!(parse(&agent, "hello\nworld\n"), None, "{client:?} text");
            assert_eq!(parse(&agent, "{\"a\":"), None, "{client:?} truncated");
        }
    }

    #[test]
    fn parse_size_cap_is_inclusive() {
        let tail = "SMF/1\nagent: Codex\nstatus: ok\nEND\n";
        let pad = |len: usize| format!("{}\n", "p".repeat(len - 1));
        let at_cap = format!("{}{tail}", pad(CAP - tail.len()));
        assert_eq!(at_cap.len(), CAP);
        let parsed = parse(&codex_agent(), &at_cap).expect("at the cap");
        assert_eq!(parsed.exit.as_deref(), Some("ok"));
        let over = format!("{}{tail}", pad(CAP - tail.len() + 1));
        assert_eq!(over.len(), CAP + 1);
        assert_eq!(parse(&codex_agent(), &over), None);
    }

    #[test]
    fn parse_prefers_footer_over_client_output() {
        let text = format!(
            "{}\nSMF/1\nstatus: failed\nuse: in=1 out=2 usd=0.5\nEND\n",
            json!({"type": "turn.completed", "usage": {"input_tokens": 50, "output_tokens": 60}})
        );
        let parsed = parse(&codex_agent(), &text).unwrap();
        assert_eq!(parsed.exit.as_deref(), Some("failed"));
        assert_eq!(parsed.tokens_in, Some(1));
        assert_eq!(parsed.tokens_out, Some(2));
        assert_eq!(parsed.cost_usd, Some(0.5));
    }

    // ---- footer ----

    #[test]
    fn footer_legacy_block_reads_exit_and_tokens() {
        let text = "log line\n---agent-footer---\nagent: Codex\ntask: T1\nrun_id: abc\n\
                    exit: ok\nfiles_changed: 2\ntokens_in: 123\ntokens_out: 45\n---end-footer---\n";
        assert_eq!(
            parse(&codex_agent(), text),
            Some(RunReport {
                tokens_in: Some(123),
                tokens_out: Some(45),
                exit: Some("ok".into()),
                ..RunReport::default()
            })
        );
    }

    #[test]
    fn footer_legacy_unknown_tokens_stay_none() {
        let text = "---agent-footer---\nexit: failed\ntokens_in: unknown\ntokens_out: -3\n\
                    ---end-footer---\n";
        assert_eq!(
            parse(&codex_agent(), text),
            Some(RunReport {
                exit: Some("failed".into()),
                ..RunReport::default()
            })
        );
    }

    #[test]
    fn footer_smf_reads_status_model_and_use() {
        let text = "SMF/1\ntask: T9\nagent: Codex\nmodel: gpt-x\nstatus: changed done\n\
                    files: 1 +2 -3\nuse: in=7 out=9 usd=1.5\nEND\n";
        assert_eq!(
            parse(&codex_agent(), text),
            Some(RunReport {
                tokens_in: Some(7),
                tokens_out: Some(9),
                cost_usd: Some(1.5),
                exit: Some("changed done".into()),
                model: Some("gpt-x".into()),
                tokens_cached: None,
            })
        );
    }

    #[test]
    fn footer_smf_unknown_model_marker_is_dropped() {
        let text = "SMF/1\nmodel: ?\nstatus: ok\nEND\n";
        let parsed = parse(&codex_agent(), text).unwrap();
        assert_eq!(parsed.model, None);
        assert_eq!(parsed.exit.as_deref(), Some("ok"));
        assert_eq!(parsed.tokens_in, None);
        assert_eq!(parsed.cost_usd, None);
    }

    #[test]
    fn footer_smf_rejects_bad_cost() {
        for usd in ["NaN", "inf", "-0.5", "abc", ""] {
            let text = format!("SMF/1\nstatus: ok\nuse: in=3 out=4 usd={usd}\nEND\n");
            let parsed = parse(&codex_agent(), &text).unwrap();
            assert_eq!(parsed.cost_usd, None, "usd={usd:?}");
            assert_eq!(parsed.tokens_in, Some(3));
            assert_eq!(parsed.tokens_out, Some(4));
        }
        let text = "SMF/1\nstatus: ok\nuse: in=3 out=4 usd=0\nEND\n";
        assert_eq!(parse(&codex_agent(), text).unwrap().cost_usd, Some(0.0));
    }

    #[test]
    fn footer_smf_use_fields_are_positional_and_numeric() {
        let swapped = "SMF/1\nstatus: ok\nuse: out=1 in=2\nEND\n";
        let parsed = parse(&codex_agent(), swapped).unwrap();
        assert_eq!((parsed.tokens_in, parsed.tokens_out), (None, None));
        let partial = "SMF/1\nstatus: ok\nuse: in=3\nEND\n";
        let parsed = parse(&codex_agent(), partial).unwrap();
        assert_eq!((parsed.tokens_in, parsed.tokens_out), (Some(3), None));
        let bad = "SMF/1\nstatus: ok\nuse: in=-1 out=x\nEND\n";
        let parsed = parse(&codex_agent(), bad).unwrap();
        assert_eq!((parsed.tokens_in, parsed.tokens_out), (None, None));
        let overflow =
            "SMF/1\nstatus: ok\nuse: in=18446744073709551616 out=18446744073709551615\nEND\n";
        let parsed = parse(&codex_agent(), overflow).unwrap();
        assert_eq!(
            (parsed.tokens_in, parsed.tokens_out),
            (None, Some(u64::MAX))
        );
    }

    #[test]
    fn footer_crlf_lines_are_accepted() {
        let text = "SMF/1\r\nagent: Codex\r\nstatus: ok\r\nuse: in=4 out=6 usd=0.5\r\nEND\r\n";
        let parsed = parse(&codex_agent(), text).unwrap();
        assert_eq!(parsed.exit.as_deref(), Some("ok"));
        assert_eq!(parsed.tokens_in, Some(4));
        assert_eq!(parsed.tokens_out, Some(6));
        assert_eq!(parsed.cost_usd, Some(0.5));
    }

    #[test]
    fn footer_last_complete_block_wins() {
        let text = "SMF/1\nstatus: ok\nuse: in=1 out=1\nEND\n\
                    SMF/1\nstatus: failed\nuse: in=9 out=8\nEND\n";
        let parsed = parse(&codex_agent(), text).unwrap();
        assert_eq!(parsed.exit.as_deref(), Some("failed"));
        assert_eq!(parsed.tokens_in, Some(9));
        let trailing = "SMF/1\nstatus: ok\nuse: in=1 out=1\nEND\nSMF/1\nstatus: failed\n";
        let parsed = parse(&codex_agent(), trailing).unwrap();
        assert_eq!(parsed.exit.as_deref(), Some("ok"));
        assert_eq!(parsed.tokens_in, Some(1));
    }

    #[test]
    fn footer_restarted_start_marker_drops_earlier_lines() {
        let text = "SMF/1\nstatus: old\nSMF/1\nstatus: new\nEND\n";
        assert_eq!(
            parse(&codex_agent(), text).unwrap().exit.as_deref(),
            Some("new")
        );
    }

    #[test]
    fn footer_unterminated_or_mismatched_block_is_ignored() {
        let agent = codex_agent();
        assert_eq!(parse(&agent, "SMF/1\nstatus: ok\n"), None);
        assert_eq!(parse(&agent, "SMF/1\nstatus: ok\n---end-footer---\n"), None);
        assert_eq!(parse(&agent, "---agent-footer---\nexit: ok\nEND\n"), None);
        assert_eq!(parse(&agent, "END\nstatus: ok\n"), None);
    }

    #[test]
    fn footer_requires_exit_key_for_its_format() {
        let agent = codex_agent();
        // An SMF block needs status, a legacy block needs exit.
        assert_eq!(parse(&agent, "SMF/1\nexit: ok\nEND\n"), None);
        assert_eq!(
            parse(&agent, "---agent-footer---\nstatus: ok\n---end-footer---\n"),
            None
        );
        assert_eq!(parse(&agent, "SMF/1\nEND\n"), None);
    }

    #[test]
    fn footer_exit_value_bounds() {
        let agent = codex_agent();
        let block = |value: &str| format!("SMF/1\nstatus: {value}\nEND\n");
        assert_eq!(parse(&agent, &block("")), None);
        assert_eq!(parse(&agent, &block("   ")), None);
        assert_eq!(parse(&agent, &block(&"x".repeat(161))), None);
        let ok = "x".repeat(160);
        assert_eq!(parse(&agent, &block(&ok)).unwrap().exit, Some(ok));
        assert_eq!(parse(&agent, &block("a\u{7}b")), None);
        assert_eq!(parse(&agent, &block("a\tb")), None);
    }

    #[test]
    fn footer_block_size_limit() {
        let agent = codex_agent();
        let small = format!("SMF/1\nstatus: ok\n{}END\n", "pad: x\n".repeat(500));
        assert!(small.len() < 4096);
        assert!(parse(&agent, &small).is_some());
        let large = format!("SMF/1\nstatus: ok\n{}END\n", "pad: x\n".repeat(700));
        assert!(large.len() > 4096);
        assert_eq!(parse(&agent, &large), None);
    }

    #[test]
    fn footer_agent_name_must_match_when_present() {
        let other = "SMF/1\nagent: Grok\nstatus: ok\nEND\n";
        assert_eq!(parse(&codex_agent(), other), None);
        let same = "SMF/1\nagent: CODEX\nstatus: ok\nEND\n";
        assert!(parse(&codex_agent(), same).is_some());
        let none = "SMF/1\nstatus: ok\nEND\n";
        assert!(parse(&codex_agent(), none).is_some());
        let deepseek = entity("DeepSeek-OR", Client::DeepSeek, Some("deepseek"), None);
        let alias = "SMF/1\nagent: deepseek\nstatus: ok\nEND\n";
        assert!(parse(&deepseek, alias).is_some());
        assert_eq!(parse(&deepseek, other), None);
    }

    #[test]
    fn footer_mismatch_falls_back_to_client_parser() {
        let text = format!(
            "{}\nSMF/1\nagent: Grok\nstatus: ok\nEND\n",
            json!({"type": "turn.completed", "usage": {"input_tokens": 11, "output_tokens": 2}})
        );
        let parsed = parse(&codex_agent(), &text).unwrap();
        assert_eq!(parsed.tokens_in, Some(11));
        assert_eq!(parsed.tokens_out, Some(2));
        assert_eq!(parsed.exit.as_deref(), Some("ok"));
    }

    // ---- events ----

    #[test]
    fn events_skips_malformed_and_oversized_lines() {
        let big = format!("{{\"k\":\"{}\"}}", "x".repeat(1024 * 1024));
        assert!(big.len() > 1024 * 1024);
        let text = format!("{{\"a\":1}}\nnot json\n\n{big}\n{{\"b\":2}}\n");
        let rows: Vec<Value> = events(&text).collect();
        assert_eq!(rows, vec![json!({"a": 1}), json!({"b": 2})]);
        assert_eq!(events("").count(), 0);
    }

    // ---- codex ----

    #[test]
    fn codex_turn_completed_reports_raw_input_and_ok() {
        let text = json!({"type": "turn.completed", "usage": {
            "input_tokens": 100, "cached_input_tokens": 40, "output_tokens": 7}})
        .to_string();
        assert_eq!(
            parse(&codex_agent(), &text),
            Some(RunReport {
                tokens_in: Some(100),
                tokens_out: Some(7),
                tokens_cached: Some(40),
                exit: Some("ok".into()),
                ..RunReport::default()
            })
        );
    }

    #[test]
    fn codex_last_completed_turn_wins_and_failure_sets_exit() {
        let first = json!({"type": "turn.completed", "usage": {
            "input_tokens": 10, "cached_input_tokens": 2, "output_tokens": 3}});
        let second = json!({"type": "turn.completed", "usage": {
            "input_tokens": 30, "cached_input_tokens": 5, "output_tokens": 8}});
        let failed = json!({"type": "turn.failed"});
        let text = format!("{first}\n{second}\n");
        let parsed = parse(&codex_agent(), &text).unwrap();
        assert_eq!(parsed.tokens_in, Some(30));
        assert_eq!(parsed.tokens_cached, Some(5));
        assert_eq!(parsed.tokens_out, Some(8));
        let text = format!("{first}\n{failed}\n");
        let parsed = parse(&codex_agent(), &text).unwrap();
        assert_eq!(parsed.exit.as_deref(), Some("failed"));
        assert_eq!(parsed.tokens_in, Some(10));
    }

    #[test]
    fn codex_failure_without_usage_has_only_exit() {
        let text = json!({"type": "turn.failed"}).to_string();
        assert_eq!(
            parse(&codex_agent(), &text),
            Some(RunReport {
                exit: Some("failed".into()),
                ..RunReport::default()
            })
        );
    }

    #[test]
    fn codex_inconsistent_usage_is_not_counted() {
        // Cached above input is rejected, the terminal status is kept.
        let text = json!({"type": "turn.completed", "usage": {
            "input_tokens": 5, "cached_input_tokens": 9, "output_tokens": 1}})
        .to_string();
        assert_eq!(
            parse(&codex_agent(), &text),
            Some(RunReport {
                exit: Some("ok".into()),
                ..RunReport::default()
            })
        );
    }

    // ---- claude ----

    #[test]
    fn claude_single_message_folds_cache_into_input() {
        let text = [
            assistant("m1", 3, 2, 10, 4),
            json!({"type": "result", "is_error": false}).to_string(),
        ]
        .join("\n");
        assert_eq!(
            parse(&claude_agent(), &text),
            Some(RunReport {
                tokens_in: Some(15),
                tokens_out: Some(4),
                tokens_cached: Some(10),
                exit: Some("ok".into()),
                ..RunReport::default()
            })
        );
    }

    #[test]
    fn claude_result_error_flag_maps_to_failed_and_last_result_wins() {
        let agent = claude_agent();
        let usage = assistant("m1", 1, 0, 1, 1);
        let failed = json!({"type": "result", "is_error": true}).to_string();
        let ok = json!({"type": "result", "is_error": false}).to_string();
        let text = [usage.clone(), failed.clone()].join("\n");
        assert_eq!(
            parse(&agent, &text).unwrap().exit.as_deref(),
            Some("failed")
        );
        let text = [usage.clone(), failed, ok].join("\n");
        assert_eq!(parse(&agent, &text).unwrap().exit.as_deref(), Some("ok"));
        assert_eq!(parse(&agent, &usage).unwrap().exit, None);
    }

    #[test]
    fn claude_same_message_id_is_replaced_not_added() {
        let text = [
            assistant("m1", 1, 0, 2, 3),
            assistant("m1", 10, 0, 20, 30),
            assistant("m2", 5, 0, 6, 7),
        ]
        .join("\n");
        let parsed = parse(&claude_agent(), &text).unwrap();
        assert_eq!(parsed.tokens_in, Some(10 + 20 + 5 + 6));
        assert_eq!(parsed.tokens_cached, Some(26));
        assert_eq!(parsed.tokens_out, Some(37));
    }

    #[test]
    fn claude_falls_back_to_uuid_then_to_row_position() {
        let usage = |out: u64| {
            json!({"input_tokens": 1, "cache_creation_input_tokens": 0,
                   "cache_read_input_tokens": 2, "output_tokens": out})
        };
        let with_uuid = |uuid: &str, out: u64| {
            json!({"type": "assistant", "uuid": uuid, "message": {"usage": usage(out)}}).to_string()
        };
        let text = [with_uuid("u1", 3), with_uuid("u1", 8), with_uuid("u2", 1)].join("\n");
        let parsed = parse(&claude_agent(), &text).unwrap();
        assert_eq!(parsed.tokens_out, Some(9));
        assert_eq!(parsed.tokens_in, Some(6));
        // Without any id, each row stands alone.
        let anonymous =
            |out: u64| json!({"type": "assistant", "message": {"usage": usage(out)}}).to_string();
        let text = [anonymous(3), anonymous(4)].join("\n");
        let parsed = parse(&claude_agent(), &text).unwrap();
        assert_eq!(parsed.tokens_out, Some(7));
        assert_eq!(parsed.tokens_in, Some(6));
        assert_eq!(parsed.tokens_cached, Some(4));
    }

    #[test]
    fn claude_without_usage_rows_is_none() {
        let agent = claude_agent();
        let result = json!({"type": "result", "is_error": false}).to_string();
        assert_eq!(parse(&agent, &result), None);
        let empty_usage = json!({"type": "assistant", "message": {"id": "m", "usage": {}}});
        assert_eq!(parse(&agent, &empty_usage.to_string()), None);
        let user = json!({"type": "user", "message": {"id": "u", "usage": {
            "input_tokens": 1, "output_tokens": 1}}});
        assert_eq!(parse(&agent, &user.to_string()), None);
    }

    #[test]
    fn claude_missing_cache_read_leaves_input_unknown() {
        let row = json!({"type": "assistant", "message": {"id": "m", "usage": {
            "input_tokens": 4, "cache_creation_input_tokens": 1, "output_tokens": 2}}});
        let parsed = parse(&claude_agent(), &row.to_string()).unwrap();
        assert_eq!(parsed.tokens_in, None);
        assert_eq!(parsed.tokens_cached, None);
        assert_eq!(parsed.tokens_out, Some(2));
    }

    #[test]
    fn claude_skips_malformed_and_oversized_rows() {
        let big =
            json!({"type": "assistant", "message": {"id": "big", "pad": "x".repeat(1024 * 1024),
            "usage": {"input_tokens": 999, "cache_creation_input_tokens": 0,
                      "cache_read_input_tokens": 0, "output_tokens": 999}}})
            .to_string();
        assert!(big.len() > 1024 * 1024);
        let text = [
            "garbage".to_owned(),
            assistant("m1", 2, 0, 3, 4),
            big,
            "{\"type\":".to_owned(),
        ]
        .join("\n");
        let parsed = parse(&claude_agent(), &text).unwrap();
        assert_eq!(parsed.tokens_in, Some(5));
        assert_eq!(parsed.tokens_out, Some(4));
    }

    #[test]
    fn claude_overflowing_totals_become_unknown() {
        let text = [
            assistant("a", 1, 0, u64::MAX, 1),
            assistant("b", 1, 0, 1, 1),
        ]
        .join("\n");
        let parsed = parse(&claude_agent(), &text).unwrap();
        assert_eq!(parsed.tokens_cached, None);
        assert_eq!(parsed.tokens_in, None);
    }

    // ---- grok ----

    #[test]
    fn grok_non_snapshot_text_is_none() {
        let agent = entity("Grok", Client::Grok, Some("grok"), None);
        assert_eq!(parse(&agent, "{}"), None);
        assert_eq!(parse(&agent, "{\"sessionId\":\"s\"}"), None);
        assert_eq!(parse(&agent, "[1,2]"), None);
    }

    // ---- gemini ----

    fn gemini_doc(models: Value) -> String {
        json!({"stats": {"models": models}}).to_string()
    }

    #[test]
    fn gemini_single_model_totals_and_name() {
        let text = gemini_doc(json!({"gemini-x": {"tokens": {
            "prompt": 100, "candidates": 20, "cached": 30}}}));
        for client in [Client::GeminiAg, Client::GeminiGpt, Client::GeminiCli] {
            let agent = entity("G", client, None, None);
            assert_eq!(
                parse(&agent, &text),
                Some(RunReport {
                    tokens_in: Some(100),
                    tokens_out: Some(20),
                    tokens_cached: Some(30),
                    model: Some("gemini-x".into()),
                    ..RunReport::default()
                })
            );
        }
    }

    #[test]
    fn gemini_sums_models_and_drops_model_name() {
        let text = gemini_doc(json!({
            "a": {"tokens": {"prompt": 1, "candidates": 2, "cached": 3}},
            "b": {"tokens": {"prompt": 10, "candidates": 20, "cached": 30}},
        }));
        let agent = entity("G", Client::GeminiAg, None, None);
        assert_eq!(
            parse(&agent, &text),
            Some(RunReport {
                tokens_in: Some(11),
                tokens_out: Some(22),
                tokens_cached: Some(33),
                ..RunReport::default()
            })
        );
    }

    #[test]
    fn gemini_error_field_marks_failed() {
        let agent = entity("G", Client::GeminiAg, None, None);
        let models = json!({"m": {"tokens": {"prompt": 1, "candidates": 1, "cached": 0}}});
        let failed = json!({"error": {"message": "boom"}, "stats": {"models": models}});
        assert_eq!(
            parse(&agent, &failed.to_string()).unwrap().exit.as_deref(),
            Some("failed")
        );
        let null = json!({"error": null, "stats": {"models": models}});
        assert_eq!(parse(&agent, &null.to_string()).unwrap().exit, None);
    }

    #[test]
    fn gemini_missing_counter_only_blanks_that_total() {
        let text = gemini_doc(json!({
            "a": {"tokens": {"prompt": 4, "candidates": 5, "cached": 6}},
            "b": {"tokens": {"prompt": 7, "candidates": 8}},
        }));
        let parsed = parse(&entity("G", Client::GeminiAg, None, None), &text).unwrap();
        assert_eq!(parsed.tokens_in, Some(11));
        assert_eq!(parsed.tokens_out, Some(13));
        assert_eq!(parsed.tokens_cached, None);
    }

    #[test]
    fn gemini_non_integer_or_overflowing_counter_is_unknown() {
        let agent = entity("G", Client::GeminiAg, None, None);
        let text = gemini_doc(json!({
            "a": {"tokens": {"prompt": u64::MAX, "candidates": "2", "cached": 1.5}},
            "b": {"tokens": {"prompt": 1, "candidates": 2, "cached": 1}},
        }));
        let parsed = parse(&agent, &text).unwrap();
        assert_eq!(parsed.tokens_in, None);
        assert_eq!(parsed.tokens_out, None);
        assert_eq!(parsed.tokens_cached, None);
        let max = gemini_doc(json!({"a": {"tokens": {
            "prompt": u64::MAX, "candidates": 0, "cached": 0}}}));
        assert_eq!(parse(&agent, &max).unwrap().tokens_in, Some(u64::MAX));
    }

    #[test]
    fn gemini_rejects_missing_or_empty_models() {
        let agent = entity("G", Client::GeminiAg, None, None);
        assert_eq!(parse(&agent, &gemini_doc(json!({}))), None);
        assert_eq!(parse(&agent, &gemini_doc(json!([1]))), None);
        assert_eq!(parse(&agent, "{\"stats\":{}}"), None);
        assert_eq!(parse(&agent, "{}"), None);
        assert_eq!(parse(&agent, "[]"), None);
        assert_eq!(parse(&agent, "{\"stats\":"), None);
    }

    // ---- aider / deepseek ----

    fn aider_agent(model: Option<&str>) -> Entity {
        entity("OpenRouter", Client::Aider, None, model)
    }

    #[test]
    fn aider_two_turns_sum_tokens_and_cost() {
        let text = "Aider v0.86.2\n\
            Model: openrouter/foo/bar with diff edit format\n\
            Tokens: 2k sent, 500 cache hit, 10 received. Cost: $0.50 message, $0.50 session.\n\
            some chatter\n\
            Tokens: 1k sent, 200 cache hit, 5 received. Cost: $0.25 message, $0.75 session.\n";
        assert_eq!(
            parse(&aider_agent(Some("fallback")), text),
            Some(RunReport {
                tokens_in: Some(3000),
                tokens_out: Some(15),
                tokens_cached: Some(700),
                cost_usd: Some(0.75),
                exit: None,
                model: Some("openrouter/foo/bar".into()),
            })
        );
    }

    #[test]
    fn aider_model_prefixes_markdown_and_default() {
        let line = "Tokens: 100 sent, 20 received. Cost: $0.50 message, $0.50 session.";
        let main = format!("> Main model: m/one with whole edit format\n> {line}\n");
        let parsed = parse(&aider_agent(None), &main).unwrap();
        assert_eq!(parsed.model.as_deref(), Some("m/one"));
        assert_eq!(parsed.tokens_in, Some(100));
        assert_eq!(parsed.tokens_out, Some(20));
        assert_eq!(parsed.cost_usd, Some(0.5));
        let bare = format!("{line}\n");
        assert_eq!(parse(&aider_agent(None), &bare).unwrap().model, None);
        let parsed = parse(&aider_agent(Some("dflt/model")), &bare).unwrap();
        assert_eq!(parsed.model.as_deref(), Some("dflt/model"));
        let later = format!("{line}\nModel: m/two\n");
        let parsed = parse(&aider_agent(Some("dflt/model")), &later).unwrap();
        assert_eq!(parsed.model.as_deref(), Some("m/two"));
    }

    #[test]
    fn aider_without_cache_or_cost_keeps_prompt_total() {
        let text = "Tokens: 100 sent, 20 received.\n";
        assert_eq!(
            parse(&aider_agent(None), text),
            Some(RunReport {
                tokens_in: Some(100),
                tokens_out: Some(20),
                ..RunReport::default()
            })
        );
    }

    #[test]
    fn aider_one_turn_without_cost_blanks_total_cost() {
        let text = "Tokens: 100 sent, 20 received. Cost: $0.50 message, $0.50 session.\n\
                    Tokens: 40 sent, 5 received.\n";
        let parsed = parse(&aider_agent(None), text).unwrap();
        assert_eq!(parsed.tokens_in, Some(140));
        assert_eq!(parsed.tokens_out, Some(25));
        assert_eq!(parsed.cost_usd, None);
        // The order does not matter.
        let text = "Tokens: 40 sent, 5 received.\n\
                    Tokens: 100 sent, 20 received. Cost: $0.50 message, $0.50 session.\n";
        assert_eq!(parse(&aider_agent(None), text).unwrap().cost_usd, None);
    }

    #[test]
    fn aider_cache_hit_only_on_some_turns_blanks_cached_total() {
        let text = "Tokens: 100 sent, 30 cache hit, 2 received.\n\
                    Tokens: 50 sent, 1 received.\n";
        let parsed = parse(&aider_agent(None), text).unwrap();
        assert_eq!(parsed.tokens_cached, None);
        assert_eq!(parsed.tokens_in, Some(150));
        assert_eq!(parsed.tokens_out, Some(3));
    }

    #[test]
    fn aider_no_tokens_lines_is_none() {
        let agent = aider_agent(Some("m"));
        assert_eq!(parse(&agent, "Model: x/y\nhello\n"), None);
        assert_eq!(parse(&agent, "Tokens:\n"), None);
        assert_eq!(parse(&agent, "tokens: 1 sent, 1 received.\n"), None);
    }

    #[test]
    fn aider_malformed_tokens_line_discards_the_report() {
        let good = "Tokens: 100 sent, 20 received.";
        for bad in [
            "Tokens: garbage",
            "Tokens: 1.23k sent, 5 received.",
            "Tokens: 10 sent, 20 cache hit, 5 received.",
            "Tokens: 10 sent, 5 received. Cost: $x message, $y session.",
        ] {
            let text = format!("{good}\n{bad}\n");
            assert_eq!(parse(&aider_agent(None), &text), None, "{bad}");
            let text = format!("{bad}\n{good}\n");
            assert_eq!(parse(&aider_agent(None), &text), None, "{bad}");
        }
    }

    #[test]
    fn aider_overflowing_totals_become_unknown() {
        let text = "Tokens: 18446744073709551615 sent, 1 received.\n\
                    Tokens: 1 sent, 1 received.\n";
        let parsed = parse(&aider_agent(None), text).unwrap();
        assert_eq!(parsed.tokens_in, None);
        assert_eq!(parsed.tokens_out, Some(2));
    }

    #[test]
    fn deepseek_client_uses_the_aider_parser() {
        let agent = entity(
            "DeepSeek-OR",
            Client::DeepSeek,
            Some("deepseek"),
            Some("ds/m"),
        );
        let text =
            "Tokens: 300 sent, 100 cache hit, 9 received. Cost: $0.25 message, $1.00 session.\n";
        assert_eq!(
            parse(&agent, text),
            Some(RunReport {
                tokens_in: Some(300),
                tokens_out: Some(9),
                tokens_cached: Some(100),
                cost_usd: Some(0.25),
                exit: None,
                model: Some("ds/m".into()),
            })
        );
    }
}
