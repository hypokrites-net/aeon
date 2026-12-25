// SPDX-License-Identifier: BSD-3-Clause
use super::super::reviewer;
use super::*;

fn set(v: &Value) -> Option<BTreeSet<&str>> {
    v.as_array()?.iter().map(Value::as_str).collect()
}

pub fn tests(after: bool, before: bool, regression: bool) -> bool {
    after && !before && regression
}

pub fn grade(t: &Value, a: &Value) -> io::Result<Value> {
    let kind = string(&t["answer_check"], "kind");
    let gold = &t["gold"];
    let mut score = json!({"kind":kind});
    let pass = match kind {
        "natural-plan" => plans::passes(t,a),
        "accessibility-fix" => pages::passes(t,a),
        "external-tests" => return Ok(json!({"kind":kind,"status":"ungradable-here","pass":null})),
        "tests" => tests(
            a["after"] == true,
            a["before"] != false,
            a["regression"] == true,
        ),
        "gold-lines" | "computed" if t["defects"].is_array() => {
            let m = reviewer::grade(t, &a.to_string())?;
            score["findings"] = m.clone();
            reviewer::passes(&m)
        }
        "computed" => set(&t["required"]).is_some_and(|g| Some(g) == set(a)),
        "gold-set" => {
            let g = set(gold).ok_or_else(invalid)?;
            if let Some(x) = set(a) {
                score["f1"] = json!(if x.is_empty() && g.is_empty() {
                    1.
                } else {
                    2. * x.intersection(&g).count() as f64 / (g.len() + x.len()) as f64
                });
                x == g
            } else {
                false
            }
        }
        "exact" => !gold.is_null() && a == gold,
        "similarity" => {
            // Reduced token multiset Dice score. Never accept a candidate-supplied score.
            fn tokens(s: &str) -> BTreeMap<String, usize> {
                let mut counts = BTreeMap::new();
                let mut word = String::new();
                for c in s.chars().chain([' ']) {
                    if c.is_alphanumeric() || c == '_' {
                        word.push(c)
                    } else {
                        if !word.is_empty() {
                            *counts.entry(std::mem::take(&mut word)).or_default() += 1
                        }
                        if !c.is_whitespace() {
                            *counts.entry(c.to_string()).or_default() += 1
                        }
                    }
                }
                counts
            }
            let g = tokens(gold.as_str().ok_or_else(invalid)?);
            let x = tokens(a.as_str().unwrap_or(""));
            let common: usize = x.iter().map(|(k, n)| n.min(g.get(k).unwrap_or(&0))).sum();
            let sim = if g.is_empty() && x.is_empty() {
                1.0
            } else {
                2. * common as f64 / g.values().chain(x.values()).sum::<usize>().max(1) as f64
            };
            score["similarity"] = json!(sim);
            score["reduced"] = json!(true);
            sim > 0.8
        }
        _ => return Err(invalid()),
    };
    score["pass"] = json!(pass);
    Ok(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tests_truth_table() {
        assert!(tests(true, false, true));
        assert!(!tests(false, false, true));
        assert!(!tests(true, true, true));
        assert!(!tests(true, false, false));
        assert!(!tests(false, true, false));
        assert!(!tests(false, false, false));
        assert!(!tests(true, true, false));
        assert!(!tests(false, true, true));
    }

    fn with_kind(k: &str) -> Value {
        json!({"answer_check": {"kind": k}})
    }

    #[test]
    fn grade_external_tests_is_ungradable() {
        let out = grade(&with_kind("external-tests"), &json!({})).unwrap();
        assert_eq!(out["kind"].as_str(), Some("external-tests"));
        assert_eq!(out["status"].as_str(), Some("ungradable-here"));
        assert!(out["pass"].is_null());
    }

    #[test]
    fn grade_tests_kind() {
        let t = with_kind("tests");
        let pass = |a: Value| grade(&t, &a).unwrap()["pass"].clone();
        assert_eq!(pass(json!({"after": true, "before": false, "regression": true})), true);
        assert_eq!(pass(json!({"after": false, "before": false, "regression": true})), false);
        assert_eq!(pass(json!({"after": true, "before": true, "regression": true})), false);
        assert_eq!(pass(json!({"after": true, "before": false, "regression": false})), false);
        // A missing "before" is treated as before=true, so it fails.
        assert_eq!(pass(json!({"after": true, "regression": true})), false);
        assert_eq!(pass(json!({"before": false, "regression": true})), false);
        assert_eq!(pass(json!({"after": true, "before": false})), false);
    }

    #[test]
    fn grade_computed_required_set() {
        let t = json!({"answer_check": {"kind": "computed"}, "required": ["a", "b"]});
        assert_eq!(grade(&t, &json!(["b", "a"])).unwrap()["pass"], true);
        assert_eq!(grade(&t, &json!(["a"])).unwrap()["pass"], false);
        assert_eq!(grade(&t, &json!(["a", "b", "c"])).unwrap()["pass"], false);
        assert_eq!(grade(&t, &json!("a")).unwrap()["pass"], false);
        let missing = json!({"answer_check": {"kind": "computed"}});
        assert_eq!(grade(&missing, &json!(["a"])).unwrap()["pass"], false);
        let bad = json!({"answer_check": {"kind": "computed"}, "required": "a"});
        assert_eq!(grade(&bad, &json!(["a"])).unwrap()["pass"], false);
    }

    #[test]
    fn grade_gold_set() {
        let t = json!({"answer_check": {"kind": "gold-set"}, "gold": ["a", "b"]});
        let out = grade(&t, &json!(["a", "b"])).unwrap();
        assert_eq!(out["pass"], true);
        assert_eq!(out["f1"].as_f64(), Some(1.0));
        assert_eq!(grade(&t, &json!(["b", "a"])).unwrap()["pass"], true);
        let out = grade(&t, &json!(["a"])).unwrap();
        assert_eq!(out["pass"], false);
        assert!((out["f1"].as_f64().unwrap() - 2.0 / 3.0).abs() < 1e-9);
        let out = grade(&t, &json!(["a", "b", "c"])).unwrap();
        assert_eq!(out["pass"], false);
        assert!((out["f1"].as_f64().unwrap() - 0.8).abs() < 1e-9);
        // A non-array answer fails and has no f1.
        let out = grade(&t, &json!("a")).unwrap();
        assert_eq!(out["pass"], false);
        assert!(out.get("f1").is_none());
        // Empty gold and empty answer are equal sets.
        let empty = json!({"answer_check": {"kind": "gold-set"}, "gold": []});
        let out = grade(&empty, &json!([])).unwrap();
        assert_eq!(out["pass"], true);
        assert_eq!(out["f1"].as_f64(), Some(1.0));
        // Malformed gold is rejected.
        let bad = json!({"answer_check": {"kind": "gold-set"}, "gold": "a"});
        assert!(grade(&bad, &json!(["a"])).is_err());
        let bad = json!({"answer_check": {"kind": "gold-set"}, "gold": ["a", 1]});
        assert!(grade(&bad, &json!(["a"])).is_err());
    }

    #[test]
    fn grade_exact() {
        let t = json!({"answer_check": {"kind": "exact"}, "gold": "x"});
        assert_eq!(grade(&t, &json!("x")).unwrap()["pass"], true);
        assert_eq!(grade(&t, &json!("y")).unwrap()["pass"], false);
        let null = json!({"answer_check": {"kind": "exact"}, "gold": null});
        assert_eq!(grade(&null, &json!(null)).unwrap()["pass"], false);
        assert_eq!(grade(&null, &json!("x")).unwrap()["pass"], false);
        let num = json!({"answer_check": {"kind": "exact"}, "gold": 5});
        assert_eq!(grade(&num, &json!(5)).unwrap()["pass"], true);
        assert_eq!(grade(&num, &json!(6)).unwrap()["pass"], false);
    }

    #[test]
    fn grade_similarity() {
        let t = json!({"answer_check": {"kind": "similarity"}, "gold": "hello world"});
        let out = grade(&t, &json!("hello world")).unwrap();
        assert_eq!(out["pass"], true);
        assert_eq!(out["similarity"].as_f64(), Some(1.0));
        let out = grade(&t, &json!("hello there")).unwrap();
        assert_eq!(out["pass"], false);
        assert!((out["similarity"].as_f64().unwrap() - 0.5).abs() < 1e-9);
        // 5 of 6 tokens match: 10/12 > 0.8.
        let t2 = json!({"answer_check": {"kind": "similarity"}, "gold": "a b c d e f"});
        assert_eq!(grade(&t2, &json!("a b c d e x")).unwrap()["pass"], true);
        // Exactly 0.8 is not > 0.8.
        let t3 = json!({"answer_check": {"kind": "similarity"}, "gold": "a b c d e"});
        let out = grade(&t3, &json!("a b c d x")).unwrap();
        assert_eq!(out["pass"], false);
        assert!((out["similarity"].as_f64().unwrap() - 0.8).abs() < 1e-9);
        // A non-string gold is rejected.
        let bad = json!({"answer_check": {"kind": "similarity"}, "gold": 5});
        assert!(grade(&bad, &json!("x")).is_err());
        // A non-string answer is treated as empty.
        let out = grade(&t, &json!(5)).unwrap();
        assert_eq!(out["pass"], false);
        assert_eq!(out["similarity"].as_f64(), Some(0.0));
        // Empty gold and empty answer are identical.
        let empty = json!({"answer_check": {"kind": "similarity"}, "gold": ""});
        let out = grade(&empty, &json!("")).unwrap();
        assert_eq!(out["pass"], true);
        assert_eq!(out["similarity"].as_f64(), Some(1.0));
    }

    #[test]
    fn grade_unknown_kind_is_err() {
        assert!(grade(&with_kind("nope"), &json!({})).is_err());
        assert!(grade(&json!({}), &json!({})).is_err());
    }

    #[test]
    fn grade_gold_lines_without_defects_is_err() {
        let t = json!({"answer_check": {"kind": "gold-lines"}, "gold": "x"});
        assert!(grade(&t, &json!("x")).is_err());
    }
}
