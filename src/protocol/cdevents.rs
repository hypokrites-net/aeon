// SPDX-License-Identifier: BSD-3-Clause
//! CDEvents v0.5.0: the delivery stages after A2A says completed.
use serde_json::{Map, Value, json};

pub const SPEC: &str = "0.5.0";

pub const CHANGE_CREATED: &str = "dev.cdevents.change.created.0.4.0";
pub const CHANGE_UPDATED: &str = "dev.cdevents.change.updated.0.3.0";
pub const CHANGE_REVIEWED: &str = "dev.cdevents.change.reviewed.0.3.0";
pub const CHANGE_MERGED: &str = "dev.cdevents.change.merged.0.3.0";
pub const CHANGE_ABANDONED: &str = "dev.cdevents.change.abandoned.0.3.0";
pub const TEST_STARTED: &str = "dev.cdevents.testcaserun.started.0.3.0";
pub const TEST_FINISHED: &str = "dev.cdevents.testcaserun.finished.0.3.0";

pub const TYPES: &[&str] = &[
    CHANGE_CREATED,
    CHANGE_UPDATED,
    CHANGE_REVIEWED,
    CHANGE_MERGED,
    CHANGE_ABANDONED,
    TEST_STARTED,
    TEST_FINISHED,
];

/// `aeon event` names, each with its CDEvents type.
pub const NAMES: &[(&str, &str)] = &[
    ("change.created", CHANGE_CREATED),
    ("change.updated", CHANGE_UPDATED),
    ("change.reviewed", CHANGE_REVIEWED),
    ("change.merged", CHANGE_MERGED),
    ("change.abandoned", CHANGE_ABANDONED),
    ("testcaserun.started", TEST_STARTED),
    ("testcaserun.finished", TEST_FINISHED),
];

pub const OUTCOMES: &[&str] = &["success", "failure", "cancel", "error"];
pub const REASONS: &[&str] = &["rejected", "superseded"];

pub fn by_name(name: &str) -> Option<&'static str> {
    NAMES
        .iter()
        .find(|(n, t)| *n == name || *t == name)
        .map(|(_, t)| *t)
}

/// The display stage of a CDEvents type (profile §3); `None` when unknown.
pub fn stage(kind: &str, reason: Option<&str>) -> Option<&'static str> {
    Some(match kind {
        CHANGE_CREATED | CHANGE_UPDATED => "finished-unreviewed",
        TEST_STARTED => "reviewing",
        TEST_FINISHED | CHANGE_REVIEWED => "reviewed",
        CHANGE_MERGED => "landed",
        CHANGE_ABANDONED => match reason? {
            "rejected" => "rejected",
            "superseded" => "superseded",
            _ => return None,
        },
        _ => return None,
    })
}

/// What a stage event says beyond its type.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Detail {
    /// The change or test run; the task ID when not given.
    pub subject: Option<String>,
    /// The repository, for change events.
    pub repo: Option<String>,
    /// testcaserun.finished: success, failure, cancel or error.
    pub outcome: Option<String>,
    /// change.abandoned: rejected or superseded (`liminal.reason`); a test
    /// run's reason otherwise.
    pub reason: Option<String>,
    /// The change artifact's fields (branch, base, commit, lines, files).
    pub change: Option<Value>,
    /// Who reviewed it (`liminal.reviewer`): a name, and no more than that.
    pub reviewer: Option<String>,
    /// change.merged: when it landed (`liminal.at`), where that is said later.
    pub at: Option<String>,
}

/// Check a stage event's detail against its type.
pub fn check(kind: &str, detail: &Detail) -> Result<(), String> {
    if !TYPES.contains(&kind) {
        return Err(format!("unknown CDEvents type {kind}"));
    }
    if kind == TEST_FINISHED {
        match detail.outcome.as_deref() {
            Some(o) if OUTCOMES.contains(&o) => {}
            _ => {
                return Err(
                    "testcaserun.finished needs --outcome success|failure|cancel|error".into(),
                );
            }
        }
    } else if detail.outcome.is_some() {
        return Err("--outcome is only for testcaserun.finished".into());
    }
    let judged = [
        CHANGE_REVIEWED,
        CHANGE_MERGED,
        CHANGE_ABANDONED,
        TEST_FINISHED,
    ];
    if detail.reviewer.is_some() && !judged.contains(&kind) {
        return Err(
            "--reviewer is only for change.reviewed, change.merged, change.abandoned \
             and testcaserun.finished"
                .into(),
        );
    }
    if detail.at.is_some() && kind != CHANGE_MERGED {
        return Err("--at is only for change.merged".into());
    }
    if kind == CHANGE_ABANDONED
        && !detail
            .reason
            .as_deref()
            .is_some_and(|r| REASONS.contains(&r))
    {
        return Err("change.abandoned needs --reason rejected|superseded".into());
    }
    Ok(())
}

/// The CDEvents body (the CloudEvent's `data`).
pub fn body(
    kind: &str,
    task: &str,
    id: &str,
    source: &str,
    time: &str,
    detail: &Detail,
    usage: &Map<String, Value>,
) -> Value {
    let test = kind.starts_with("dev.cdevents.testcaserun.");
    let subject_id = detail.subject.clone().unwrap_or_else(|| task.to_owned());
    let mut content = Map::new();
    if test {
        content.insert(
            "environment".into(),
            json!({"id": "aeon", "source": source}),
        );
        content.insert(
            "testCase".into(),
            json!({"id": task, "type": "integration"}),
        );
        if let Some(outcome) = &detail.outcome {
            content.insert("outcome".into(), outcome.clone().into());
        }
        if let Some(reason) = &detail.reason {
            content.insert("reason".into(), reason.clone().into());
        }
    } else {
        let repo = detail.repo.clone().unwrap_or_else(|| "unknown".into());
        content.insert("repository".into(), json!({"id": repo, "source": source}));
        if kind == CHANGE_CREATED || kind == CHANGE_UPDATED {
            content.insert(
                "description".into(),
                format!("{task}: finished, unreviewed").into(),
            );
        }
    }
    let mut custom = usage.clone();
    if kind == CHANGE_ABANDONED
        && let Some(reason) = &detail.reason
    {
        custom.insert("liminal.reason".into(), reason.clone().into());
    }
    if let Some(change) = &detail.change {
        custom.insert("liminal.change".into(), change.clone());
    }
    for (key, said) in [
        ("liminal.reviewer", &detail.reviewer),
        ("liminal.at", &detail.at),
    ] {
        if let Some(said) = said {
            custom.insert(key.into(), said.clone().into());
        }
    }
    let mut body = json!({
        "context": {
            "specversion": SPEC,
            "id": id,
            "source": source,
            "type": kind,
            "timestamp": time,
        },
        "subject": {
            "id": subject_id,
            "source": source,
            "type": if test { "testCaseRun" } else { "change" },
            "content": content,
        },
    });
    if !custom.is_empty() {
        body["customData"] = Value::Object(custom);
        body["customDataContentType"] = "application/json".into();
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_stages() {
        assert_eq!(by_name("change.merged"), Some(CHANGE_MERGED));
        assert_eq!(by_name(CHANGE_MERGED), Some(CHANGE_MERGED));
        assert_eq!(by_name("change.deleted"), None);
        assert_eq!(stage(CHANGE_UPDATED, None), Some("finished-unreviewed"));
        assert_eq!(
            stage(CHANGE_ABANDONED, Some("superseded")),
            Some("superseded")
        );
        assert_eq!(stage(CHANGE_ABANDONED, Some("bored")), None);
        assert_eq!(stage("dev.cdevents.pipelinerun.queued.0.2.0", None), None);
    }

    #[test]
    fn checks_outcome_and_reason() {
        let mut d = Detail::default();
        assert!(check(TEST_FINISHED, &d).is_err());
        d.outcome = Some("success".into());
        assert!(check(TEST_FINISHED, &d).is_ok());
        assert!(check(TEST_STARTED, &d).is_err());
        let mut a = Detail::default();
        assert!(check(CHANGE_ABANDONED, &a).is_err());
        a.reason = Some("rejected".into());
        assert!(check(CHANGE_ABANDONED, &a).is_ok());
    }
}
