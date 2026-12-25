// SPDX-License-Identifier: BSD-3-Clause
use super::*;

#[test]
fn a_date_is_found_behind_letters_of_any_alphabet() {
    for cell in [
        "Anthropic — 2026-12-20",
        "Zürich, 2026-12-20",
        "价格 2026-12-20",
    ] {
        let plans = plans(&format!("| Claude | Max | $100 | monthly | {cell} |"));
        assert_eq!(plans[0].date.as_deref(), Some("2026-12-20"), "{cell}");
    }
    assert_eq!(date_in("äöüäöüäöü"), None);
}

#[test]
fn time_without_a_recorded_plan_has_no_price() {
    let hour = OrchRow {
        run: "r".into(),
        task: None,
        tokens: Tokens::default(),
        serves: None,
        cached: 0,
        total: None,
        duration: Some(3600.0),
        est: Some(true),
    };
    assert_eq!(hour.price(None, None), (None, "unknown", true));
    let paid = hour.price(None, Some(73.0));
    assert_eq!(paid, (Some(0.1), "estimated:plan-hour", true));

    // The whole way, from a ledger without a plans.md.
    let root = crate::scratch::test_dir("cost-no-plan");
    std::fs::create_dir(crate::store::ledger_dir(&root)).unwrap();
    std::fs::write(
        crate::store::records_file(&root),
        "{\"event\":\"orch\",\"run_id\":\"o\",\"duration_s\":3600,\"est\":true,\"serves\":[\"T\"]}\n",
    )
    .unwrap();
    let (_, costs) = build(&root).unwrap();
    assert_eq!(costs.orchestration_usd, 0.0);
    let conn = Connection::open(crate::store::ledger_db(&root)).unwrap();
    let source: String = conn
        .query_row("SELECT usd_source FROM orchestration", [], |r| r.get(0))
        .unwrap();
    assert_eq!(source, "unknown");
}
