// SPDX-License-Identifier: BSD-3-Clause
use super::*;
pub(super) struct Table;
impl Source for Table {
    fn name(&self) -> &'static str {
        "litellm"
    }
    fn url(&self) -> &'static str {
        "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json"
    }
    fn terms(&self) -> &'static str {
        "LiteLLM MIT public price table, one GET per refresh"
    }
    fn automatic(&self) -> bool {
        true
    }
    fn parse(&self, text: &str) -> Option<Batch> {
        let v: Value = serde_json::from_str(text).ok()?;
        let mut b = Batch::default();
        for m in MODELS {
            if m.lite == "sample_spec" {
                continue;
            }
            if let Some(row) = v.get(m.lite) {
                let cost = |key: &str| -> Option<f64> {
                    let raw = row[key]
                        .as_f64()
                        .or_else(|| row[key].as_str().and_then(|s| s.parse::<f64>().ok()));
                    raw.filter(|x| *x >= 0.0).map(|x| x * 1e6)
                };
                match cost("input_cost_per_token").zip(cost("output_cost_per_token")) {
                    Some((inp, out)) if inp == 0.0 || out == 0.0 => {
                        if is_local(row) {
                            b.add(m, Some((inp, out)));
                        } else {
                            b.add(m, None);
                        }
                    }
                    pair => b.add(m, pair),
                }
            }
        }
        (!b.prices.is_empty() || !b.flags.is_empty()).then_some(b)
    }
}

fn is_local(row: &Value) -> bool {
    matches!(
        row.get("litellm_provider").and_then(Value::as_str),
        Some("ollama" | "local" | "vllm" | "hosted_vllm" | "text-completion-ollama")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(key: &str, input: Option<f64>, output: Option<f64>) -> String {
        let mut fields = Vec::new();
        if let Some(v) = input {
            fields.push(format!("\"input_cost_per_token\":{}", v));
        }
        if let Some(v) = output {
            fields.push(format!("\"output_cost_per_token\":{}", v));
        }
        format!("\"{}\":{{{}}}", key, fields.join(","))
    }

    fn row_with_provider(
        key: &str,
        input: Option<f64>,
        output: Option<f64>,
        provider: Option<&str>,
    ) -> String {
        let mut fields = Vec::new();
        if let Some(v) = input {
            fields.push(format!("\"input_cost_per_token\":{}", v));
        }
        if let Some(v) = output {
            fields.push(format!("\"output_cost_per_token\":{}", v));
        }
        if let Some(p) = provider {
            fields.push(format!("\"litellm_provider\":\"{p}\""));
        }
        format!("\"{}\":{{{}}}", key, fields.join(","))
    }

    #[test]
    fn rejects_non_json() {
        assert!(Table.parse("not json").is_none());
    }

    #[test]
    fn rejects_empty_object() {
        assert!(Table.parse("{}").is_none());
    }

    #[test]
    fn parses_prices_per_million() {
        let key = MODELS[0].lite;
        let text = format!("{{{}}}", row(key, Some(0.000001), Some(0.000002)));
        let batch = Table.parse(&text).expect("row should parse");
        assert_eq!(batch.prices.len(), 1);
        let price = &batch.prices[0];
        assert_eq!(price.model.id, MODELS[0].id);
        assert!((price.input - 1.0).abs() < 1e-9, "input {}", price.input);
        assert!((price.output - 2.0).abs() < 1e-9, "output {}", price.output);
        assert!(batch.flags.is_empty());
    }

    #[test]
    fn missing_output_flags_without_price() {
        let key = MODELS[0].lite;
        let text = format!("{{{}}}", row(key, Some(0.000001), None));
        let batch = Table.parse(&text).expect("flagged row should still parse");
        assert!(batch.prices.is_empty());
        assert_eq!(batch.flags.len(), 1);
        assert!(batch.flags[0].contains(MODELS[0].id));
    }

    #[test]
    fn missing_input_flags_without_price() {
        let key = MODELS[0].lite;
        let text = format!("{{{}}}", row(key, None, Some(0.000002)));
        let batch = Table.parse(&text).expect("flagged row should still parse");
        assert!(batch.prices.is_empty());
        assert_eq!(batch.flags.len(), 1);
        assert!(batch.flags[0].contains(MODELS[0].id));
    }

    #[test]
    fn zero_cost_non_local_flagged() {
        let key = MODELS[0].lite;
        let text = format!("{{{}}}", row_with_provider(key, Some(0.0), Some(0.0), None));
        let batch = Table
            .parse(&text)
            .expect("zero-cost row should still parse");
        assert!(batch.prices.is_empty());
        assert_eq!(batch.flags.len(), 1);
        assert!(batch.flags[0].contains(MODELS[0].id));
    }

    #[test]
    fn zero_cost_local_kept() {
        let key = MODELS[0].lite;
        let text = format!(
            "{{{}}}",
            row_with_provider(key, Some(0.0), Some(0.0), Some("ollama"))
        );
        let batch = Table
            .parse(&text)
            .expect("local zero-cost row should parse");
        assert_eq!(batch.prices.len(), 1);
        assert!((batch.prices[0].input).abs() < 1e-9);
        assert!((batch.prices[0].output).abs() < 1e-9);
        assert!(batch.flags.is_empty());
    }

    #[test]
    fn string_costs_parsed() {
        let key = MODELS[0].lite;
        let text = format!(
            "{{\"{key}\":{{\"input_cost_per_token\":\"0.000001\",\"output_cost_per_token\":\"0.000002\"}}}}"
        );
        let batch = Table.parse(&text).expect("string costs should parse");
        assert_eq!(batch.prices.len(), 1);
        assert!((batch.prices[0].input - 1.0).abs() < 1e-9);
        assert!((batch.prices[0].output - 2.0).abs() < 1e-9);
    }

    #[test]
    fn scientific_notation_parsed() {
        let key = MODELS[0].lite;
        let text = format!(
            "{{\"{key}\":{{\"input_cost_per_token\":1e-6,\"output_cost_per_token\":2e-6}}}}"
        );
        let batch = Table
            .parse(&text)
            .expect("scientific notation should parse");
        assert_eq!(batch.prices.len(), 1);
        assert!((batch.prices[0].input - 1.0).abs() < 1e-9);
        assert!((batch.prices[0].output - 2.0).abs() < 1e-9);
    }

    #[test]
    fn negative_values_rejected() {
        let key = MODELS[0].lite;
        let text = format!(
            "{{\"{key}\":{{\"input_cost_per_token\":-0.000001,\"output_cost_per_token\":0.000002}}}}"
        );
        let batch = Table
            .parse(&text)
            .expect("negative-cost row should still parse");
        assert!(batch.prices.is_empty());
        assert_eq!(batch.flags.len(), 1);
        assert!(batch.flags[0].contains(MODELS[0].id));
    }

    #[test]
    fn sample_spec_ignored() {
        let key = MODELS[0].lite;
        let text = format!(
            "{{\"sample_spec\":{{\"input_cost_per_token\":1.0,\"output_cost_per_token\":1.0}},\"{key}\":{{\"input_cost_per_token\":0.000001,\"output_cost_per_token\":0.000002}}}}"
        );
        let batch = Table.parse(&text).expect("should parse");
        assert_eq!(batch.prices.len(), 1);
        assert_eq!(batch.prices[0].model.id, MODELS[0].id);
    }
}
