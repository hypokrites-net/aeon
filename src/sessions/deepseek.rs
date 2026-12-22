// SPDX-License-Identifier: BSD-3-Clause
//! Aider 0.86.2. Dispatch redirects history and disables analytics.
use super::{
    Report, Reported, Session, SessionAdapter, Turn, Usage, entries, label, read_lines,
    read_records,
};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::{
    fs::File,
    io::{self, BufReader},
    path::Path,
};

pub struct DeepSeek;

impl SessionAdapter for DeepSeek {
    fn scan(&self, home: &Path, since: Option<DateTime<Utc>>) -> io::Result<Report> {
        let mut report = Report::default();
        let local = entries(home, false)?;
        // An analytics log is opt-in. Prefer exact counters to their rendered copies.
        let mut has_analytics = false;
        for name in [
            ".aider.analytics.jsonl",
            ".aider.analytics.log",
            ".aider.analytics.json",
        ] {
            let path = home.join(name);
            if local.contains(&path) {
                has_analytics = analytics(File::open(path)?, since, &mut report)?;
                break;
            }
        }
        let chat = home.join(".aider.chat.history.md");
        if !has_analytics && local.contains(&chat) {
            history(&chat, None, since, &mut report)?;
        }

        let runs = super::dispatch_logs(home, "deepseek-")?;
        for (id, paths) in runs {
            for path in paths.into_iter().flatten() {
                if history(&path, Some(&id), since, &mut report)? {
                    break;
                }
            }
        }
        Ok(report)
    }
}

#[derive(Default)]
struct Chat {
    model: Option<String>,
    turns: Vec<Turn>,
}

impl Chat {
    fn finish(&mut self, id: Option<&str>, report: &mut Report) {
        self.model = None;
        if !self.turns.is_empty() {
            report.sessions.push(Session {
                summary: None,
                session_id: None,
                span: None,
                run_id: id.map(str::to_owned),
                turns: std::mem::take(&mut self.turns),
            });
        }
    }
}

fn model(name: &str) -> Option<String> {
    (name.starts_with("openrouter/deepseek/")
        && name.len() <= 256
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/-._:".contains(&b)))
    .then(|| name.to_owned())
}

fn analytics(file: File, since: Option<DateTime<Utc>>, report: &mut Report) -> io::Result<bool> {
    let mut chat = Chat::default();
    let mut found = false;
    let mut filtered = false;
    read_lines(BufReader::new(file), report, |row, report| {
        match row["event"].as_str()? {
            "launched" => {
                chat.finish(None, report);
                filtered = false;
            }
            "message_send" => {
                let time = DateTime::from_timestamp(row["time"].as_i64()?, 0)?;
                let p = &row["properties"];
                let name = label(&p["main_model"])?;
                let m = model(&name);
                if m.is_none() && name != "openrouter/REDACTED" {
                    report.unknown += 1;
                    return Some(());
                }
                let prompt = p["prompt_tokens"].as_u64()?;
                let output = p["completion_tokens"].as_u64()?;
                let money = |v: &Value| {
                    if v.is_null() {
                        Some(None)
                    } else {
                        Some(Some(v.as_f64().filter(|n| *n >= 0.0)?))
                    }
                };
                let cost = money(&p["cost"])?;
                let total = money(&p["total_cost"])?;
                found = true;
                if since.is_some_and(|cutoff| time < cutoff) {
                    filtered = true;
                    return Some(());
                }
                chat.turns.push(Turn {
                    model: m,
                    usage: Usage {
                        output_tokens: Some(output),
                        ..Usage::default()
                    },
                    reported: Some(Reported {
                        prompt_tokens: prompt,
                        rounded: false,
                        cost_usd: cost,
                        session_cost_usd: total.filter(|_| !filtered),
                    }),
                    ..Turn::default()
                });
            }
            _ => report.unknown += 1,
        }
        Some(())
    })?;
    chat.finish(None, report);
    Ok(found)
}

// Chat headers have local wall time without an offset. Use the file's UTC
// modification time for the whole snapshot instead of assuming a time zone.
fn history(
    path: &Path,
    id: Option<&str>,
    since: Option<DateTime<Utc>>,
    report: &mut Report,
) -> io::Result<bool> {
    let file = File::open(path)?;
    if let Some(cutoff) = since
        && DateTime::<Utc>::from(file.metadata()?.modified()?) < cutoff
    {
        return Ok(true);
    }
    let markdown = path.extension().is_some_and(|s| s == "md");
    let mut chat = Chat::default();
    let start = report.sessions.len();
    let mut continuation = false;
    read_records(BufReader::new(file), report, |buf, report| {
        let pending = std::mem::take(&mut continuation);
        let line = std::str::from_utf8(buf).ok()?.trim_end();
        if line.is_empty() {
            return Some(());
        }
        if line.starts_with("# aider chat started at ") {
            chat.finish(id, report);
            return Some(());
        }
        if pending && let Some(cost) = line.strip_prefix("Cost: $") {
            let (message, total) = costs(cost)?;
            let r = chat.turns.last_mut()?.reported.as_mut()?;
            r.cost_usd = Some(message);
            r.session_cost_usd = Some(total);
            return Some(());
        }
        let text = if markdown {
            line.strip_prefix("> ").unwrap_or("")
        } else {
            line
        };
        if let Some(rest) = text
            .strip_prefix("Model: ")
            .or_else(|| text.strip_prefix("Main model: "))
        {
            chat.model = model(rest.split_whitespace().next()?);
        } else if let Some(rest) = text.strip_prefix("Tokens: ")
            && (id.is_some() || chat.model.is_some())
        {
            let turn = parse_turn(rest, chat.model.clone())?;
            continuation = rest.ends_with(" received.");
            chat.turns.push(turn);
        } else {
            report.unknown += 1
        }
        Some(())
    })?;
    chat.finish(id, report);
    Ok(report.sessions.len() > start)
}

fn costs(text: &str) -> Option<(f64, f64)> {
    let (a, b) = text.strip_suffix(" session.")?.split_once(" message, $")?;
    let parse = |s: &str| s.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0);
    Some((parse(a)?, parse(b)?))
}

fn tokens(s: &str) -> Option<u64> {
    if let Some(k) = s.strip_suffix('k') {
        let (whole, tenth) = match k.split_once('.') {
            Some((w, t)) if t.len() == 1 => (w, t.parse::<u64>().ok()?),
            Some(_) => return None,
            None => (k, 0),
        };
        whole
            .parse::<u64>()
            .ok()?
            .checked_mul(1000)?
            .checked_add(tenth * 100)
    } else {
        s.parse().ok()
    }
}

pub(crate) fn parse_turn(text: &str, model: Option<String>) -> Option<Turn> {
    let (counts, price) = text.split_once(" received.")?;
    let (inputs, received) = counts.rsplit_once(", ")?;
    let mut parts = inputs.split(", ");
    let sent = tokens(parts.next()?.strip_suffix(" sent")?)?;
    let output = tokens(received)?;
    let mut cached = None;
    for part in parts {
        if let Some(n) = part.strip_suffix(" cache write") {
            tokens(n)?;
        } else if cached.is_none() {
            cached = Some(tokens(part.strip_suffix(" cache hit")?)?);
        } else {
            return None;
        }
    }
    let (cost_usd, session_cost_usd) = if price.is_empty() {
        (None, None)
    } else {
        let (a, b) = costs(price.strip_prefix(" Cost: $")?)?;
        (Some(a), Some(b))
    };
    Some(Turn {
        model,
        usage: Usage {
            input_tokens: match cached {
                Some(hit) => Some(sent.checked_sub(hit)?),
                None => None,
            },
            cached_input_tokens: cached,
            output_tokens: Some(output),
            reasoning_output_tokens: None,
        },
        reported: Some(Reported {
            prompt_tokens: sent,
            rounded: counts.contains('k'),
            cost_usd,
            session_cost_usd,
        }),
        ..Turn::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_plain_integer() {
        assert_eq!(tokens("123"), Some(123));
        assert_eq!(tokens("0"), Some(0));
    }

    #[test]
    fn tokens_thousands_with_one_decimal() {
        assert_eq!(tokens("12.3k"), Some(12300));
        assert_eq!(tokens("0.5k"), Some(500));
    }

    #[test]
    fn tokens_thousands_whole_only() {
        assert_eq!(tokens("5k"), Some(5000));
    }

    #[test]
    fn tokens_rejects_two_decimals() {
        assert_eq!(tokens("1.23k"), None);
    }

    #[test]
    fn tokens_rejects_non_number() {
        assert_eq!(tokens("abc"), None);
        assert_eq!(tokens("abck"), None);
    }

    #[test]
    fn tokens_rejects_thousands_overflow() {
        assert_eq!(tokens("18446744073709552k"), None);
    }

    #[test]
    fn costs_message_and_session() {
        assert_eq!(costs("0.01 message, $0.05 session."), Some((0.01, 0.05)));
        assert_eq!(costs("0.00 message, $0.00 session."), Some((0.0, 0.0)));
    }

    #[test]
    fn costs_requires_session_suffix() {
        assert_eq!(costs("0.01 message, $0.05"), None);
    }

    #[test]
    fn costs_rejects_negative() {
        assert_eq!(costs("-0.01 message, $0.05 session."), None);
        assert_eq!(costs("0.01 message, $-0.05 session."), None);
    }

    #[test]
    fn costs_rejects_non_finite() {
        assert_eq!(costs("NaN message, $0.05 session."), None);
        assert_eq!(costs("inf message, $0.05 session."), None);
    }

    #[test]
    fn parse_turn_rounded_tokens_without_costs() {
        let turn = parse_turn("1.2k sent, 300 received.", None).unwrap();
        assert_eq!(turn.usage.input_tokens, None);
        assert_eq!(turn.usage.cached_input_tokens, None);
        assert_eq!(turn.usage.output_tokens, Some(300));
        assert_eq!(turn.usage.reasoning_output_tokens, None);
        let reported = turn.reported.unwrap();
        assert_eq!(reported.prompt_tokens, 1200);
        assert!(reported.rounded);
        assert_eq!(reported.cost_usd, None);
        assert_eq!(reported.session_cost_usd, None);
    }

    #[test]
    fn parse_turn_reads_message_and_session_costs() {
        let text = "1.2k sent, 300 received. Cost: $0.01 message, $0.02 session.";
        let turn = parse_turn(text, None).unwrap();
        let reported = turn.reported.unwrap();
        assert_eq!(reported.prompt_tokens, 1200);
        assert_eq!(reported.cost_usd, Some(0.01));
        assert_eq!(reported.session_cost_usd, Some(0.02));
    }

    #[test]
    fn parse_turn_subtracts_cache_hit_from_input() {
        let name = "openrouter/deepseek/deepseek-v4.1-flash".to_owned();
        let text = "2k sent, 500 cache hit, 10 received.";
        let turn = parse_turn(text, Some(name.clone())).unwrap();
        assert_eq!(turn.model, Some(name));
        assert_eq!(turn.usage.input_tokens, Some(1500));
        assert_eq!(turn.usage.cached_input_tokens, Some(500));
        assert_eq!(turn.usage.output_tokens, Some(10));
        let reported = turn.reported.unwrap();
        assert_eq!(reported.prompt_tokens, 2000);
    }

    #[test]
    fn parse_turn_accepts_and_ignores_cache_write() {
        let text = "100 sent, 30 cache write, 50 cache hit, 20 received.";
        let turn = parse_turn(text, None).unwrap();
        assert_eq!(turn.usage.input_tokens, Some(50));
        assert_eq!(turn.usage.cached_input_tokens, Some(50));
        assert_eq!(turn.usage.output_tokens, Some(20));
        let reported = turn.reported.unwrap();
        assert_eq!(reported.prompt_tokens, 100);
        assert!(!reported.rounded);
    }

    #[test]
    fn parse_turn_rejects_two_cache_hits() {
        let text = "100 sent, 50 cache hit, 30 cache hit, 20 received.";
        assert!(parse_turn(text, None).is_none());
    }

    #[test]
    fn parse_turn_rejects_cache_hit_above_sent() {
        let text = "100 sent, 200 cache hit, 20 received.";
        assert!(parse_turn(text, None).is_none());
    }

    #[test]
    fn parse_turn_requires_received_marker() {
        assert!(parse_turn("1.2k sent, 300", None).is_none());
    }
}
