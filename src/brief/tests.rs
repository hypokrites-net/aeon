// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use std::fs;

const INPUT: &str = r#"{"event":"end","run_id":"prior","agent":"Codex","ts":"2026-03-02T07:59:59Z"}
{"event":"end","run_id":"a","task":"T1","agent":"Codex","ts":"2026-03-02T08:00:00Z","wall_s":60,"cost_usd":4,"tokens":{"in":2,"out":2}}
{"event":"outcome","run_id":"a","result":"landed","landed_added":4,"landed_removed":0}
{"event":"start","run_id":"b","agent":"Codex","task":"T1","ts":"2026-03-08T07:30:00Z"}
{"event":"end","run_id":"b","ts":"2026-03-08T08:00:00Z","duration_s":10,"tokens":{"in":99,"out":1}}
{"event":"balance","agent":"Codex","run_id":"b","cost_usd":3}
{"event":"correct","replaces":"b","tokens":{"in":3,"out":1}}
{"event":"outcome","run_id":"b","result":"landed","landed_added":3,"landed_removed":1}
{"event":"end","run_id":"c","agent":"Codex","ts":"2026-03-09T06:59:59Z","wall_s":20,"cost_usd":1,"tokens":{"in":6,"out":2},"exit":1}
{"event":"outcome","run_id":"c","result":"failed"}
{"event":"start","run_id":"open","agent":"Codex","ts":"2026-03-09T05:00:00Z"}
{"event":"end","run_id":"today","agent":"Codex","ts":"2026-03-09T07:00:00Z"}
{"event":"probe","agent":"Codex","window":"weekly","resets_at":"2026-03-07T12:00:00Z","ts":"2026-03-02T08:00:00Z","used_pct":80}
{"event":"probe","agent":"Codex","window":"weekly","resets_at":"2026-03-07T12:00:00Z","ts":"2026-03-06T08:00:00Z","used_pct":90}
{"event":"probe","agent":"Codex","window":"weekly","resets_at":"2026-03-14T12:00:00Z","ts":"2026-03-08T09:00:00Z","used_pct":1}
{"event":"probe","agent":"Codex","window":"weekly","resets_at":"2026-03-14T12:00:00Z","ts":"2026-03-09T06:00:00Z","used_pct":6}
"#;

fn row<'a>(doc: &'a Value, window: &str) -> &'a Value {
    doc[window]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["agent"] == "Codex")
        .unwrap()
}

#[test]
fn golden_windows_and_stable_publication() {
    let date: NaiveDate = "2026-03-09".parse().unwrap();
    let now = "2026-03-09T15:00:00Z".parse().unwrap();
    let ledger = crate::ledger::read(INPUT.as_bytes()).unwrap();
    let mut git = BTreeMap::new();
    for i in 1..=7 {
        let mut counts = Counts::default();
        if i == 1 || i == 7 {
            counts.by_agent.insert(
                "Codex".into(),
                Lines {
                    added: 3,
                    removed: 1,
                    tests_added: 1,
                },
            );
        }
        git.insert(date - Days::new(i), counts);
    }
    let data = Sources {
        ledger: &ledger,
        files: 1,
        git: &git,
        rates: &Value::Null,
        market: &json!({"schema":1,"source":"aeon","date":"2026-03-09","tier":"coding-standard","standard_price_per_task":8,"standard":2000000,"in":1,"out":1}),
    };
    let bytes = data.snapshot(date, now).unwrap();
    let path = std::env::temp_dir().join(format!("aeon-brief-{}.json", std::process::id()));
    publish::write(&path, &bytes).unwrap();
    publish::write(&path, &data.snapshot(date, now).unwrap()).unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert!(publish::write(&path, &vec![0; 1024 * 1024 + 1]).is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    fs::remove_file(path).unwrap();
    let doc: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(doc["standard_price_per_task"], 8.0);
    assert_eq!(time(&doc["generated_at"]), Some(now));
    assert_eq!(doc["day"]["start"], "2026-03-08");
    assert_eq!(doc["week"]["start"], "2026-03-02");
    let new = json!({"window":"weekly","resets_at":"2026-03-14T12:00:00Z","used_pct":6.0,"points":5.0,"reasons":{}});
    let old = json!({"window":"weekly","resets_at":"2026-03-07T12:00:00Z","used_pct":90.0,"points":10.0,"reasons":{}});
    assert_eq!(
        row(&doc, "day"),
        &json!({
            "agent":"Codex","runs":2,"landed":1,"landed_tasks":1,"failed":1,"stalled":1,"dead":1,"retried":0,"land_pct":50.0,
            "median_seconds":15.0,"added":3,"removed":1,"tests_added":1,"landed_lines":4,
            "tokens_in":9,"tokens_out":3,"tokens_per_landed_task":12.0,"tokens_per_landed_line":3.0,
            "cost_usd":4.0,"usd_per_landed_task":4.0,"usd_per_landed_line":1.0,
            "quota":[new],"quota_points":5.0,"market_standard_usd":2000000.0,"market_usd_per_line":1.0,"standard_price_per_task":8.0,"reasons":{}
        })
    );
    assert_eq!(
        row(&doc, "week"),
        &json!({
            "agent":"Codex","runs":3,"landed":2,"landed_tasks":1,"failed":1,"stalled":1,"dead":1,"retried":0,"land_pct":200./3.,
            "median_seconds":20.0,"added":6,"removed":2,"tests_added":2,"landed_lines":8,
            "tokens_in":11,"tokens_out":5,"tokens_per_landed_task":16.0,"tokens_per_landed_line":2.0,
            "cost_usd":8.0,"usd_per_landed_task":8.0,"usd_per_landed_line":1.0,
            "quota":[old,new],"quota_points":15.0,"market_standard_usd":2000000.0,"market_usd_per_line":1.0,"standard_price_per_task":8.0,"reasons":{}
        })
    );
}

#[test]
fn missing_rates_are_explained() {
    let ledger = crate::ledger::read(INPUT.as_bytes()).unwrap();
    let data = Sources {
        ledger: &ledger,
        files: 1,
        git: &BTreeMap::new(),
        rates: &json!({"Codex":{"billing":"plan"}}),
        market: &Value::Null,
    };
    let doc: Value = serde_json::from_slice(
        &data
            .snapshot(
                "2026-03-09".parse().unwrap(),
                "2026-03-09T15:00:00Z".parse().unwrap(),
            )
            .unwrap(),
    )
    .unwrap();
    for window in ["day", "week"] {
        let r = row(&doc, window);
        for key in [
            "cost_usd",
            "usd_per_landed_task",
            "usd_per_landed_line",
            "market_standard_usd",
            "standard_price_per_task",
            "landed_lines",
        ] {
            assert!(r[key].is_null());
            assert!(r["reasons"][key].is_string());
        }
        assert_eq!(r["reasons"]["cost_usd"], "missing monthly rate");
    }
}

#[test]
fn offline_sources_and_incomplete_fields() {
    let root = std::env::temp_dir().join(format!("aeon-export-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let path = root.join("out.json");
    let now = "2026-03-09T07:00:00Z".parse().unwrap();
    let read = || {
        export(&root, &path, None, now).unwrap();
        serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap()
    };
    assert!(row(&read(), "day")["runs"].is_null());
    fs::create_dir(crate::store::ledger_dir(&root)).unwrap();
    fs::write(crate::store::ledger_dir(&root).join("a.jsonl"), INPUT).unwrap();
    fs::write(
        crate::store::ledger_dir(&root).join("b.jsonl"),
        r#"{"event":"correct","replaces":"c","tokens":{"in":6}}
{"event":"probe","agent":"Codex","window":"weekly","ts":"2026-03-09T06:30:00Z","used_pct":11}
{"event":"probe","agent":"Codex","window":"hourly","ts":"2026-03-09T06:30:00Z","used_pct":37}
"#,
    )
    .unwrap();
    fs::write(
        root.join("history.json"),
        r#"{"agents":{"Codex":{"billing":"plan","monthly_usd":52}}}"#,
    )
    .unwrap();
    let doc = read();
    let r = row(&doc, "day");
    assert_eq!(r["quota_points"], 10.0);
    assert_eq!(r["quota"][0]["used_pct"], 37.0);
    assert!(r["quota"][0]["points"].is_null());
    assert!((r["cost_usd"].as_f64().unwrap() - 1.2).abs() < 1e-10);
    assert_eq!(r["tokens_in"], 9);
    assert!(r["tokens_out"].is_null());
    assert!(r["tokens_per_landed_task"].is_null());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_day_of_the_autumn_change_has_25_hours() {
    let d: NaiveDate = "2026-11-01".parse().unwrap();
    assert_eq!(
        midnight(d.succ_opt().unwrap()) - midnight(d),
        Duration::hours(25)
    );
}

#[test]
fn git_uses_pacific_commit_date() {
    use crate::git::{Git, Query};
    struct Fixture;
    impl Git for Fixture {
        fn common(&self, _: &Path) -> io::Result<std::path::PathBuf> {
            Ok("common".into())
        }
        fn read(&self, _: &Path, _: Query) -> io::Result<Vec<u8>> {
            let t = "2026-03-09T06:59:59Z".parse::<Time>().unwrap().timestamp();
            Ok(format!(
                "@{} {t}\0fix\n\nCoded-By: Codex\n\0\n8\t2\tsrc/x.rs\0",
                "a".repeat(40)
            )
            .into_bytes())
        }
    }
    let d = "2026-03-08".parse().unwrap();
    let days = Counts::daily_by(
        &Fixture,
        &BTreeSet::from(["tree".into()]),
        None,
        d,
        d,
        pacific,
    )
    .unwrap();
    assert_eq!(days[&d].by_agent["Codex"].added, 8);
}

#[test]
fn gemini_gpt_in_brief() {
    for name in ["Gemini-AG (Claude/GPT)", "Gemini-GPT"] {
        let ledger = crate::ledger::read(INPUT.replace("Codex", name).as_bytes()).unwrap();
        let data = Sources {
            ledger: &ledger,
            files: 1,
            git: &BTreeMap::new(),
            rates: &Value::Null,
            market: &Value::Null,
        };
        let bytes = data
            .snapshot(
                "2026-03-09".parse().unwrap(),
                "2026-03-09T15:00:00Z".parse().unwrap(),
            )
            .unwrap();
        let doc: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(
            doc["day"]["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["agent"] == "Gemini-GPT" && r["runs"] == 2)
        );
        assert!(!doc.to_string().contains("Claude/GPT"));
    }
}

#[test]
fn export_reads_the_state_dir_it_is_given() {
    let state = std::env::temp_dir().join(format!("aeon-export-state-{}", std::process::id()));
    let _ = fs::remove_dir_all(&state);
    fs::create_dir_all(crate::store::ledger_dir(&state)).unwrap();
    fs::write(crate::store::ledger_dir(&state).join("a.jsonl"), INPUT).unwrap();
    let path = state.join("out.json");
    execute(&state, &path, Some("2026-03-09".parse().unwrap())).unwrap();
    let doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(doc["coverage"]["ledger_files"], 1);
    fs::remove_dir_all(&state).unwrap();
}
