// SPDX-License-Identifier: BSD-3-Clause
//! Canonical JSON: every object's keys sorted, at every depth.
//!
//! serde_json keeps maps sorted unless some crate in the build turns on its
//! `preserve_order` feature (liminal-net does: its protocol keeps key order).
//! Aeon's printed output, its hashes and every text compared with a record
//! must not depend on that, so they go through here.
use serde::Serialize;
use serde_json::{Map, Value};

/// The same value with every object's keys in sorted order.
pub fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for k in keys {
                out.insert(k.clone(), sorted(&map[k]));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

/// Compact canonical text.
pub fn to_string<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<String> {
    Ok(sorted(&serde_json::to_value(value)?).to_string())
}

/// Pretty canonical text.
pub fn to_string_pretty<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<String> {
    serde_json::to_string_pretty(&sorted(&serde_json::to_value(value)?))
}

/// Pretty canonical bytes.
pub fn to_vec_pretty<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec_pretty(&sorted(&serde_json::to_value(value)?))
}

/// Canonical text for printing a value that is already a `Value`.
pub fn text(value: &Value) -> String {
    sorted(value).to_string()
}

/// Writes canonical compact JSON.
pub fn to_writer<W: std::io::Write, T: Serialize + ?Sized>(
    writer: W,
    value: &T,
) -> serde_json::Result<()> {
    serde_json::to_writer(writer, &sorted(&serde_json::to_value(value)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An object built in reverse insertion order: what `preserve_order`
    /// keeps, and a sorted map would not.
    fn reversed() -> Value {
        let mut inner = Map::new();
        for k in ["z", "m", "a"] {
            inner.insert(k.into(), Value::from(k));
        }
        let mut outer = Map::new();
        outer.insert(
            "zeta".into(),
            Value::Array(vec![Value::Object(inner.clone())]),
        );
        outer.insert("beta".into(), Value::Object(inner));
        outer.insert("alpha".into(), Value::from(1));
        Value::Object(outer)
    }

    fn forward() -> Value {
        serde_json::json!({
            "alpha": 1,
            "beta": {"a": "a", "m": "m", "z": "z"},
            "zeta": [{"a": "a", "m": "m", "z": "z"}],
        })
    }

    #[test]
    fn output_is_the_same_whatever_the_insertion_order() {
        let want =
            r#"{"alpha":1,"beta":{"a":"a","m":"m","z":"z"},"zeta":[{"a":"a","m":"m","z":"z"}]}"#;
        assert_eq!(text(&reversed()), want);
        assert_eq!(text(&forward()), want);
        assert_eq!(to_string(&reversed()).unwrap(), want);
        assert_eq!(
            to_string_pretty(&reversed()).unwrap(),
            to_string_pretty(&forward()).unwrap()
        );
        let mut w = Vec::new();
        to_writer(&mut w, &reversed()).unwrap();
        assert_eq!(w, want.as_bytes());
    }

    #[test]
    fn hashes_are_the_same_whatever_the_insertion_order() {
        assert_eq!(
            crate::bench::suite_hash(&reversed()),
            crate::bench::suite_hash(&forward())
        );
        assert_eq!(
            crate::bench::suite_hash(&reversed()),
            format!("{:016x}", crate::bench::fnv1a(text(&forward()).as_bytes()))
        );
    }

    #[test]
    fn task_feature_text_is_the_same_whatever_the_insertion_order() {
        let mut files = Map::new();
        files.insert("src/a.rs".into(), Value::Object(Map::new()));
        files.insert("README.md".into(), Value::Object(Map::new()));
        let task = serde_json::json!({"id": "T1", "task": "x", "files": Value::Object(files)});
        let text = crate::prompt::effort::task_features(&task)["text"].clone();
        assert!(
            text.as_str().unwrap().ends_with(" README.md src/a.rs"),
            "{text}"
        );
    }
}
