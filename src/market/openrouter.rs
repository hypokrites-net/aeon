// SPDX-License-Identifier: BSD-3-Clause
use super::*;
pub(super) struct List;
impl Source for List {
    fn name(&self) -> &'static str {
        "openrouter"
    }
    fn url(&self) -> &'static str {
        "https://openrouter.ai/api/v1/models"
    }
    fn terms(&self) -> &'static str {
        "Public model list API, one unauthenticated GET per refresh"
    }
    fn automatic(&self) -> bool {
        true
    }
    fn parse(&self, text: &str) -> Option<Batch> {
        let v: Value = serde_json::from_str(text).ok()?;
        let mut b = Batch::default();
        for row in v["data"].as_array()? {
            let id = row["id"].as_str()?;
            if let Some(m) = MODELS.iter().find(|m| m.id == id) {
                let cost =
                    |key: &str| Some(row["pricing"][key].as_str()?.parse::<f64>().ok()? * 1e6);
                b.add(m, cost("prompt").zip(cost("completion")));
            }
        }
        (!b.prices.is_empty() || !b.flags.is_empty()).then_some(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(rows: &str) -> String {
        format!(r#"{{"data":[{}]}}"#, rows)
    }

    fn row(id: &str, prompt: &str, completion: &str) -> String {
        let pricing = format!(r#"{{"prompt":"{}","completion":"{}"}}"#, prompt, completion);
        format!(r#"{{"id":"{}","pricing":{}}}"#, id, pricing)
    }

    #[test]
    fn string_prices_are_scaled_by_1e6() {
        let m = &MODELS[0];
        let b = List.parse(&data(&row(m.id, "0.5", "0.25"))).unwrap();
        assert_eq!(b.prices.len(), 1);
        assert_eq!(b.prices[0].model.id, m.id);
        assert_eq!(b.prices[0].input, 500000.0);
        assert_eq!(b.prices[0].output, 250000.0);
        assert!(b.flags.is_empty());
    }

    #[test]
    fn non_numeric_price_string_gives_a_flag() {
        let m = &MODELS[0];
        let b = List.parse(&data(&row(m.id, "free", "0.25"))).unwrap();
        assert!(b.prices.is_empty());
        assert_eq!(b.flags.len(), 1);
        assert!(b.flags[0].contains(m.id));
    }

    #[test]
    fn unknown_ids_are_ignored_and_alone_give_none() {
        let unknown = "no-such-model";
        assert!(MODELS.iter().all(|known| known.id != unknown));
        let unknown_row = row(unknown, "0.5", "0.25");
        assert!(List.parse(&data(&unknown_row)).is_none());
        let m = &MODELS[0];
        let known_row = row(m.id, "0.5", "0.25");
        let b = List
            .parse(&data(&format!("{},{}", unknown_row, known_row)))
            .unwrap();
        assert_eq!(b.prices.len(), 1);
        assert_eq!(b.prices[0].model.id, m.id);
    }

    #[test]
    fn row_without_string_id_gives_none() {
        let good = row(MODELS[0].id, "0.5", "0.25");
        for bad in ["{}", r#"{"id":7}"#, r#"{"id":null}"#] {
            assert!(List.parse(&data(&format!("{},{}", good, bad))).is_none());
        }
    }

    #[test]
    fn missing_data_gives_none() {
        assert!(List.parse("{}").is_none());
        assert!(List.parse(r#"{"models":[]}"#).is_none());
        assert!(List.parse(r#"{"data":{}}"#).is_none());
    }
}
