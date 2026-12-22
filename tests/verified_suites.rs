use aeon::bench::{CALIBRATION_SUITES, VERIFIED_SUITES, suite, suite_hash};

#[test]
fn bench_files_and_calibration_suites_are_loadable() {
    for &name in CALIBRATION_SUITES {
        assert!(
            suite(name).is_some(),
            "cannot load CALIBRATION_SUITES entry {name}"
        );
    }

    for entry in std::fs::read_dir("bench").unwrap() {
        let entry = entry.unwrap();
        let file = entry.file_name();
        let file = file.to_str().expect("non-UTF-8 filename in bench");
        let Some(name) = file.strip_suffix(".json") else {
            continue;
        };
        // schedule.json is the bench schedule (configuration), not a suite.
        if name == "schedule" {
            continue;
        }
        if entry.file_type().unwrap().is_file() {
            assert!(suite(name).is_some(), "cannot load bench/{file} by name");
        }
    }
}

#[test]
fn unknown_name_and_schedule_are_not_suites() {
    assert!(suite("unknown-suite").is_none());
    assert!(suite("schedule").is_none());
}

#[test]
fn scheduled_suite_resolves() {
    let data = std::fs::read("bench/schedule.json").expect("cannot read bench/schedule.json");
    let schedule: serde_json::Value =
        serde_json::from_slice(&data).expect("invalid JSON in bench/schedule.json");
    let name = schedule["suite"]
        .as_str()
        .expect("bench/schedule.json must specify a string suite");
    assert!(suite(name).is_some(), "cannot load scheduled suite {name}");
}

#[test]
fn calibration_variants_are_recorded() {
    for entry in std::fs::read_dir("bench").unwrap() {
        let entry = entry.unwrap();
        let file = entry.file_name();
        let file = file.to_str().expect("non-UTF-8 filename in bench");
        // The unverified base calibration.json has no hyphen.
        let Some(name) = file.strip_suffix(".json") else {
            continue;
        };
        // schedule.json is the bench schedule (configuration), not a suite.
        if name == "schedule" {
            continue;
        }
        if name.starts_with("calibration-") && entry.path().is_file() {
            assert!(
                VERIFIED_SUITES.iter().any(|&(suite, _)| suite == name),
                "bench/{file} is missing from VERIFIED_SUITES"
            );
        }
    }
}

#[test]
fn verified_suite_names_resolve() {
    for &(name, _) in VERIFIED_SUITES {
        assert!(
            suite(name).is_some(),
            "cannot load VERIFIED_SUITES entry {name}"
        );
    }
}

#[test]
fn verified_suites_match_recorded_hashes() {
    for &(name, recorded) in VERIFIED_SUITES {
        let path = format!("bench/{name}.json");
        let data = std::fs::read(&path).unwrap_or_else(|err| panic!("{path}: {err}"));
        let suite = serde_json::from_slice(&data).unwrap_or_else(|err| panic!("{path}: {err}"));
        assert_eq!(
            suite_hash(&suite),
            recorded,
            "{path} changed; rerun `aeon bench verify` before updating VERIFIED_SUITES"
        );
    }
}
