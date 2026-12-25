// SPDX-License-Identifier: BSD-3-Clause
//! The tokens and dollars of an attempt.
use super::*;

/// `IN,OUT` dollars per million tokens.
pub fn parse_price(s: &str) -> Option<(f64, f64)> {
    let (i, o) = s.split_once(',')?;
    let ok = |v: &str| {
        v.trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && *n >= 0.0)
    };
    Some((ok(i)?, ok(o)?))
}

/// What a CLI's own output says an attempt spent (aider's `Tokens:` and
/// `Cost:` lines) and how long it sat in provider backoff.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CliSpend {
    pub tokens_in: Option<u64>,
    pub tokens_out: Option<u64>,
    /// The last `$X session` figure: the attempt's whole cost.
    pub usd: Option<f64>,
    /// Seconds announced in `Retrying in X seconds` lines.
    pub backoff_s: f64,
    /// Rate-limit (429) errors reported.
    pub rate_limits: u64,
    /// Aider could not apply a proposed edit.
    pub edit_format_error: bool,
}

pub(super) fn count_tokens(s: &str) -> Option<u64> {
    let s = s.trim().trim_end_matches(['.', ',']);
    let (num, mul) = match s.chars().last()? {
        'k' => (&s[..s.len() - 1], 1e3),
        'M' => (&s[..s.len() - 1], 1e6),
        _ => (s, 1.0),
    };
    num.replace(',', "")
        .parse::<f64>()
        .ok()
        .map(|n| (n * mul).round() as u64)
}

/// Parse a CLI's output for its spend (see [`CliSpend`]).
pub fn parse_cli_spend(text: &str) -> CliSpend {
    let mut out = CliSpend::default();
    for line in text.lines() {
        let l = line.trim();
        // aider prints both on one line: "Tokens: ... received. Cost: ..."
        let (l, cost) = match l.find("Cost:") {
            Some(i) => (l[..i].trim(), Some(&l[i + "Cost:".len()..])),
            None => (l, None),
        };
        if let Some(rest) = cost
            && let Some(v) = rest
                .split(',')
                .find(|p| p.trim_end_matches('.').trim_end().ends_with("session"))
                .and_then(|p| p.trim().strip_prefix('$'))
                .and_then(|p| p.split_whitespace().next())
                .and_then(|v| v.parse::<f64>().ok())
        {
            out.usd = Some(v);
        }
        if let Some(rest) = l.strip_prefix("Tokens:") {
            // "Tokens: 2.3k sent, 512 received." (cache parts may sit between)
            for part in rest.split(',') {
                let part = part.trim();
                if let Some(n) = part.strip_suffix(" sent").and_then(count_tokens) {
                    out.tokens_in = Some(out.tokens_in.unwrap_or(0) + n);
                } else if let Some(n) = part
                    .trim_end_matches('.')
                    .strip_suffix(" received")
                    .and_then(count_tokens)
                {
                    out.tokens_out = Some(out.tokens_out.unwrap_or(0) + n);
                }
            }
        } else if let Some(rest) = l.strip_prefix("Retrying in ")
            && let Some(v) = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<f64>().ok())
        {
            out.backoff_s += v;
        }
        if l.contains("RateLimitError") {
            out.rate_limits += 1;
        }
        out.edit_format_error |= l.contains("did not conform to the edit format")
            || l.contains("SEARCH/REPLACE block failed to match")
            || l.contains("SEARCH/REPLACE blocks failed to match");
    }
    out
}

pub(super) fn cli_spend(logs: &Path) -> CliSpend {
    let logs = ["stdout.log", "stderr.log"].map(|name| log_start(logs, name, 4 << 20));
    parse_cli_spend(&logs.join("\n"))
}

/// An attempt's dollars and where they came from: the usage file
/// (`reported`), the CLI's own cost line (`cli`), the model's price times
/// the CLI's token counts (`price`), or none (charged as unknown).
pub fn attempt_usd(
    usage: Option<f64>,
    cli: Option<f64>,
    tokens: Option<(u64, u64)>,
    price: Option<(f64, f64)>,
) -> (Option<f64>, Option<&'static str>) {
    if let Some(u) = usage {
        return (Some(u), Some("reported"));
    }
    // A model the price table lists as free costs nothing, whatever the
    // CLI's own price table prints (kept apart as `usd_cli`).
    if price == Some((0.0, 0.0)) && (cli.is_some() || tokens.is_some()) {
        return (Some(0.0), Some("price"));
    }
    if let Some(u) = cli.filter(|u| u.is_finite() && *u >= 0.0) {
        return (Some(u), Some("cli"));
    }
    if let (Some((i, o)), Some((pi, po))) = (tokens, price) {
        return (Some((i as f64 * pi + o as f64 * po) / 1e6), Some("price"));
    }
    (None, None)
}
