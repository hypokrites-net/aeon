// SPDX-License-Identifier: BSD-3-Clause
//! The `ledger` report: the A1-LEDGER L/10¢ document of
//! [`crate::ledger::report::report`], unchanged. `aeon ledger report` is its alias.

use super::Report;
use chrono::NaiveDate;
use serde_json::Value;
use std::path::Path;

pub struct LedgerReport;

impl Report for LedgerReport {
    fn name(&self) -> &'static str {
        "ledger"
    }
    fn about(&self) -> &'static str {
        "L/10c and value per task, agent and model at 0/7/30/90 days (reads ROOT/records.db)"
    }
    /// The ledger report has no day: it reads records.db as stored.
    fn data(&self, root: &Path, _day: Option<NaiveDate>) -> Result<Value, String> {
        crate::ledger::report::report(root)
    }
    fn text(&self, data: &Value) -> Option<String> {
        Some(crate::ledger::report::text(data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::Path;

    #[test]
    fn metadata_and_data_forwarding() {
        let report = LedgerReport;
        assert_eq!(report.name(), "ledger");
        assert!(report.about().contains("records.db"));
        let err = report
            .data(Path::new("missing-ledger-test-root"), None)
            .unwrap_err();
        assert!(err.contains("missing"));
    }

    #[test]
    fn text_forwards_values_and_handles_malformed_or_empty_json() {
        let report = LedgerReport;
        let data = json!({"market":{"l_per_10c":2.75},"agents":[],"models":[],"tasks":[],"unattributed":{"landings":0}});
        assert_eq!(
            report.text(&data).as_deref(),
            Some(crate::ledger::report::text(&data).as_str())
        );
        assert_eq!(
            report.text(&Value::Null),
            Some(crate::ledger::report::text(&Value::Null))
        );
    }

    /// The stored database is reported as it is, whatever day is asked for.
    #[test]
    fn data_is_the_ledger_document_for_any_day() {
        let root = std::env::temp_dir().join(format!("aeon-report-ledger-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let ledger = crate::store::ledger_dir(&root);
        std::fs::create_dir_all(&ledger).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ledger-cost");
        for file in std::fs::read_dir(crate::store::ledger_dir(&fixture)).unwrap() {
            let file = file.unwrap();
            std::fs::copy(file.path(), ledger.join(file.file_name())).unwrap();
        }
        crate::ledger::cost::build(&root).unwrap();
        let want = crate::ledger::report::report(&root).unwrap();
        assert!(!want["tasks"].as_array().unwrap().is_empty(), "{want}");
        for day in [None, NaiveDate::from_ymd_opt(1999, 1, 2)] {
            assert_eq!(LedgerReport.data(&root, day).unwrap(), want);
        }
        let text = LedgerReport.text(&want).unwrap();
        let task = want["tasks"][0]["task"].as_str().unwrap();
        assert!(text.contains(task), "{text}");
        assert!(LedgerReport.html(&want).is_none());
        assert!(!LedgerReport.needs_args());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
