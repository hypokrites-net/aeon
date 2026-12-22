// SPDX-License-Identifier: BSD-3-Clause
//! Manual sources consume selected visible text. Match the entire selection.
use super::*;

fn dollars(value: &str) -> Option<f64> {
    let n = value.strip_prefix('$')?;
    if !n
        .split('.')
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    n.parse().ok()
}
// Recognize signed amounts so the range check can distinguish them from layout changes.
fn amount_usd(value: &str) -> Option<f64> {
    if let Some(n) = value
        .strip_prefix("$-")
        .or_else(|| value.strip_prefix("-$"))
    {
        return dollars(&format!("${n}")).map(|v| -v);
    }
    dollars(value)
}
fn quote(id: &str, input: &str, output: &str) -> Option<Batch> {
    let model = MODELS.iter().find(|m| m.id == id)?;
    let mut b = Batch::default();
    b.add(model, Some((amount_usd(input)?, amount_usd(output)?)));
    Some(b)
}
macro_rules! page {
    ($name:ident, $url:literal, $selection:literal, |$words:ident| $body:block) => {
        pub(super) mod $name {
            use super::*;
            pub(in crate::market) struct Page;
            impl Source for Page {
                fn name(&self) -> &'static str {
                    stringify!($name)
                }
                fn url(&self) -> &'static str {
                    $url
                }
                fn terms(&self) -> &'static str {
                    concat!(
                        "Manual only. Check site terms before copying ",
                        $selection,
                        " into ",
                        stringify!($name),
                        ".txt. No automated page access."
                    )
                }
                fn parse(&self, text: &str) -> Option<Batch> {
                    if text.len() > 8192 {
                        return None;
                    }
                    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
                    let tokens = text.split_whitespace().collect::<Vec<_>>();
                    let $words = tokens.as_slice();
                    $body
                }
            }
        }
    };
}
page!(
    anthropic,
    "https://platform.claude.com/docs/en/about-claude/pricing",
    "the headers and one Sonnet row with input and output per MTok",
    |w| {
        let [
            "Name",
            "Input",
            "Output",
            "Claude",
            "Sonnet",
            version,
            i,
            "/",
            "MTok",
            o,
            "/",
            "MTok",
        ] = w
        else {
            return None;
        };
        quote(&format!("anthropic/claude-sonnet-{version}"), i, o)
    }
);
page!(
    openai,
    "https://developers.openai.com/api/docs/pricing",
    "the per-million heading and standard short-context model, input and output columns",
    |w| {
        let [
            "Prices",
            "per",
            "1M",
            "tokens.",
            "Model",
            "Input",
            "Output",
            model,
            i,
            o,
        ] = w
        else {
            return None;
        };
        quote(&format!("openai/{model}"), i, o)
    }
);
page!(
    google,
    "https://ai.google.dev/gemini-api/docs/pricing",
    "the Gemini ID and standard paid tier short-context text rates",
    |w| {
        let [
            "gemini-3.1-pro-preview",
            "Standard",
            "Paid",
            "Tier,",
            "per",
            "1M",
            "tokens",
            "in",
            "USD",
            "Input",
            "price",
            i,
            "Output",
            "price",
            o,
        ] = w
        else {
            return None;
        };
        quote("google/gemini-3.1-pro-preview", i, o)
    }
);
page!(
    xai,
    "https://docs.x.ai/developers/models",
    "the Grok ID and labelled per-million input and output rates",
    |w| {
        let [
            "grok-4.7",
            "Input",
            i,
            "/",
            "1M",
            "tokens",
            "Output",
            o,
            "/",
            "1M",
            "tokens",
        ] = w
        else {
            return None;
        };
        quote("x-ai/grok-4.7", i, o)
    }
);
page!(
    deepseek,
    "https://api-docs.deepseek.com/quick_start/pricing",
    "the Pro peak rates for input (cache miss) and output",
    |w| {
        let [
            "MODEL",
            "deepseek-v4-pro",
            "1M",
            "INPUT",
            "TOKENS",
            "(CACHE",
            "MISS)",
            "PEAK",
            i,
            "1M",
            "OUTPUT",
            "TOKENS",
            "PEAK",
            o,
        ] = w
        else {
            return None;
        };
        quote("deepseek/deepseek-v4-pro", i, o)
    }
);
page!(
    mistral,
    "https://mistral.ai/pricing",
    "the Mistral Large per-million FAQ sentence",
    |w| {
        let [
            "Mistral",
            "Large",
            "costs",
            i,
            "/M",
            "tokens",
            "in",
            "and",
            o,
            "/M",
            "tokens",
            "out.",
        ] = w
        else {
            return None;
        };
        quote("mistralai/mistral-large", i, o)
    }
);
page!(
    subscriptions,
    "https://claude.com/pricing",
    "monthly Pro or Max prices and usage limits",
    |w| {
        let mut b = Batch::default();
        let mut rest = w;
        let mut seen = std::collections::BTreeSet::new();
        while !rest.is_empty() {
            let (plan, amount, limit, tail) = match rest {
                [
                    "Pro",
                    amount,
                    "if",
                    "billed",
                    "monthly.",
                    "More",
                    "usage",
                    "than",
                    "Free,",
                    "every",
                    "5",
                    "hours",
                    "and",
                    "every",
                    "week*",
                    tail @ ..,
                ] => ("Pro", amount, "More than Free", tail),
                [
                    "Max",
                    amount,
                    "Per",
                    "month",
                    multiple,
                    "Pro",
                    "usage",
                    "every",
                    "5",
                    "hours",
                    "and",
                    "every",
                    "week*",
                    tail @ ..,
                ] if matches!(*multiple, "5x" | "20x") => ("Max", amount, *multiple, tail),
                _ => return None,
            };
            if !seen.insert((plan, limit)) {
                return None;
            }
            let usd = amount_usd(amount)?;
            if !(1.0..=1000.).contains(&usd) {
                b.flags.push(format!("{plan}: out of range"))
            } else {
                b.plans.push(json!({"provider":"anthropic","plan":plan,"monthly_usd":usd,"limit":limit,"relative_to":if plan=="Max"{"Pro"}else{"Free"},"windows":["5h","week"]}))
            }
            rest = tail;
        }
        (!w.is_empty()).then_some(b)
    }
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_page_flags_nonpositive_prices_and_layout_changes() {
        let page = openai::Page;
        assert!(!page.automatic());
        let text = include_str!("../../tests/fixtures/market/openai.txt");
        for (body, reason) in [
            (text.replace("$2.00", "$0"), RANGE),
            (text.replace("$10.00", "$-1"), RANGE),
            (
                include_str!("../../tests/fixtures/market/changed.txt").into(),
                LAYOUT,
            ),
        ] {
            let mut market = Market::default();
            market.ingest(&page, Ok(body));
            assert!(market.prices.is_empty());
            assert!(
                market.reports[0]["flags"][0]
                    .as_str()
                    .unwrap()
                    .contains(reason)
            );
        }
    }

    #[test]
    fn repeated_plan_cannot_bypass_price_checks() {
        let plans = include_str!("../../tests/fixtures/market/subscriptions.txt");
        let repeated = format!("{plans}\n{}", plans.replace("$20 ", "$201 "));
        assert!(subscriptions::Page.parse(&repeated).is_none());
    }

    #[test]
    fn dollars_accepts_plain_decimal_usd() {
        assert_eq!(dollars("$3"), Some(3.0));
        assert_eq!(dollars("$0.15"), Some(0.15));
    }

    #[test]
    fn dollars_rejects_bad_input() {
        assert_eq!(dollars("3"), None);
        assert_eq!(dollars("$"), None);
        assert_eq!(dollars("$1,000"), None);
        assert_eq!(dollars("$-1"), None);
        assert_eq!(dollars("$1e3"), None);
    }

    #[test]
    fn quote_accepts_known_model() {
        let id = MODELS[0].id;
        let batch = quote(id, "$1", "$2").expect("known model with valid prices");
        assert_eq!(batch.prices.len(), 1);
        assert_eq!(batch.prices[0].input, 1.0);
        assert_eq!(batch.prices[0].output, 2.0);
    }

    #[test]
    fn quote_rejects_unknown_model() {
        assert!(quote("unknown/model", "$1", "$2").is_none());
    }

    #[test]
    fn quote_rejects_bad_prices() {
        let id = MODELS[0].id;
        assert!(quote(id, "1", "$2").is_none());
        assert!(quote(id, "$1", "1").is_none());
    }
}
