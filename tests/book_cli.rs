// SPDX-License-Identifier: BSD-3-Clause
use aeon::bench;
use serde_json::Value;

#[test]
fn book_dispatch_preserves_data_only_verification() {
    for name in ["role-reviewer", "role-docs"] {
        let report = bench::execute(vec!["verify".into(), "--suite".into(), name.into()]).unwrap();
        assert_eq!(report["ok"], true);
        assert_eq!(
            report["hash"],
            bench::suite_hash(&bench::suite(name).unwrap())
        );
    }
    assert!(bench::execute(vec!["book".into(), "unknown".into()]).is_err());
    assert!(
        bench::execute(vec![
            "verify".into(),
            "--suite".into(),
            "book-../core".into()
        ])
        .is_err()
    );
}

#[test]
fn book_catalogue_and_default_targets() {
    let registry: Value = serde_json::from_str(include_str!("../bench/book/sources.json")).unwrap();
    let rejected: Value =
        serde_json::from_str(include_str!("../bench/book/rejected.json")).unwrap();
    let plan: Value = serde_json::from_str(include_str!("../bench/book/plan.json")).unwrap();
    let sources = registry["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 29);
    for s in sources {
        assert!(rejected.get(s["id"].as_str().unwrap()).is_none());
        for role in s["roles"].as_array().unwrap() {
            let check = &s["answer_check"][role.as_str().unwrap()];
            assert!(check.is_string() && check != "judge");
        }
    }
    assert_eq!(plan["cells"]["orchestrator/planning/S1"], 60);
    assert_eq!(plan["cells"]["tester/tests/S4"], 31);
    assert_eq!(plan["cells"]["coder/conform/S1"], 120);
    assert_eq!(plan["cells"]["ui-docs/docs-ui/S3"], 60);
    assert_eq!(plan["cells"]["coder/conform/S3"], 40);
    assert_eq!(plan["cells"].as_object().unwrap().len(), 25);
}
