// SPDX-License-Identifier: BSD-3-Clause
//! A1-PROMPT task tags: the prompt class of a queue row. Set by
//! `aeon queue tag`, else inferred from the row's files and its brief's
//! words and marked `inferred`. Unknown values are rejected.

use serde_json::{Value, json};

pub const KINDS: &[&str] = &["fix", "feature", "test", "refactor", "docs", "port"];
pub const CONTEXTS: &[&str] = &["self-contained", "read", "explore"];
pub const CHECKABLE: &[&str] = &["failing-test", "new-test", "review"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    Function,
    File,
    Files,
    CrossRepo,
}

impl Scope {
    pub const ALL: &[(&str, Scope)] = &[
        ("function", Scope::Function),
        ("file", Scope::File),
        ("files", Scope::Files),
        ("cross-repo", Scope::CrossRepo),
    ];
    pub fn parse(s: &str) -> Option<Scope> {
        Self::ALL.iter().find(|(n, _)| *n == s).map(|(_, x)| *x)
    }
    pub fn name(self) -> &'static str {
        Self::ALL.iter().find(|(_, x)| *x == self).unwrap().0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tags {
    pub kind: String,
    pub scope: Scope,
    pub context: String,
    pub checkable: String,
    pub inferred: bool,
}

fn check<'a>(field: &str, value: &'a str, allowed: &[&str]) -> Result<&'a str, String> {
    if allowed.contains(&value) {
        Ok(value)
    } else {
        Err(format!(
            "{field}: {value} is not one of {}",
            allowed.join("|")
        ))
    }
}

impl Tags {
    /// Validate one (possibly partial) field.
    pub fn set(&mut self, field: &str, value: &str) -> Result<(), String> {
        match field {
            "kind" => self.kind = check(field, value, KINDS)?.into(),
            "scope" => {
                self.scope = Scope::parse(value).ok_or_else(|| {
                    format!("scope: {value} is not one of function|file|files|cross-repo")
                })?
            }
            "context" => self.context = check(field, value, CONTEXTS)?.into(),
            "checkable" => self.checkable = check(field, value, CHECKABLE)?.into(),
            _ => return Err(format!("unknown tag {field}")),
        }
        Ok(())
    }

    /// Read a row's stored `tags`; every value is validated.
    pub fn from_json(v: &Value) -> Result<Tags, String> {
        let obj = v.as_object().ok_or("tags: not an object")?;
        let mut t = Tags::blank();
        for f in ["kind", "scope", "context", "checkable"] {
            let x = obj
                .get(f)
                .and_then(Value::as_str)
                .ok_or_else(|| format!("tags: missing {f}"))?;
            t.set(f, x)?;
        }
        if let Some(k) = obj.keys().find(|k| {
            !matches!(
                k.as_str(),
                "kind" | "scope" | "context" | "checkable" | "inferred"
            )
        }) {
            return Err(format!("unknown tag {k}"));
        }
        t.inferred = obj
            .get("inferred")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(t)
    }

    pub fn to_json(&self) -> Value {
        let mut v = json!({
            "kind": self.kind,
            "scope": self.scope.name(),
            "context": self.context,
            "checkable": self.checkable,
        });
        if self.inferred {
            v["inferred"] = json!(true);
        }
        v
    }

    fn blank() -> Tags {
        Tags {
            kind: "feature".into(),
            scope: Scope::File,
            context: "read".into(),
            checkable: "new-test".into(),
            inferred: false,
        }
    }
}

/// Tags for an untagged row from its file count and its brief's words.
pub fn infer(row: &Value, brief: &str) -> Tags {
    let text = brief.to_lowercase();
    let has = |w: &[&str]| w.iter().any(|x| text.contains(x));
    // The kind is read from whole words: "report" is no port, "fixture" no fix.
    let words: std::collections::BTreeSet<&str> =
        text.split(|c: char| !c.is_alphanumeric()).collect();
    let word = |list: &str| list.split(' ').any(|w| words.contains(w));
    let files = row["files"].as_array().map_or(0, Vec::len);
    // Empty entries ("a,", "a,,b", " ") are not repos.
    let repos = row["repo"]
        .as_str()
        .map_or(0, |r| r.split(',').filter(|p| !p.trim().is_empty()).count());
    let kind = if word("port ported porting") {
        "port"
    } else if word("fix fixes fixed fixing bug bugs regression regressions crash crashes crashed") {
        "fix"
    } else if word(
        "refactor refactored refactoring rename renamed renaming extract extracted extracting",
    ) {
        "refactor"
    } else if text.trim_start().starts_with("test") || has(&["add tests", "write tests"]) {
        "test"
    } else if !text.is_empty() && has(&["readme", "docs only", "document "]) && files <= 1 {
        "docs"
    } else {
        "feature"
    };
    let scope = if repos > 1 || has(&["cross-repo", "across repos", "every repo"]) {
        Scope::CrossRepo
    } else if files > 1 {
        Scope::Files
    } else if files == 1 && has(&["one function", "the function", "fn "]) {
        Scope::Function
    } else {
        Scope::File
    };
    let context = if has(&["explore", "investigate", "find where", "search"]) {
        "explore"
    } else if scope <= Scope::File && has(&["self-contained", "code below", "exact code"]) {
        "self-contained"
    } else {
        "read"
    };
    let checkable = if has(&["failing test", "test fails"]) {
        "failing-test"
    } else if has(&["review", "audit"]) && !has(&["test"]) {
        "review"
    } else {
        "new-test"
    };
    Tags {
        kind: kind.into(),
        scope,
        context: context.into(),
        checkable: checkable.into(),
        inferred: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trailing_or_empty_repo_entries_are_not_cross_repo() {
        for repo in ["aeon,", "aeon,,", ", aeon", "aeon, ", " "] {
            let t = infer(&json!({"repo": repo, "files": ["a.rs"]}), "");
            assert_eq!(t.scope, Scope::File, "repo {repo:?}");
        }
        let t = infer(&json!({"repo": "a,b", "files": ["a.rs"]}), "");
        assert_eq!(t.scope, Scope::CrossRepo);
    }

    #[test]
    fn infer_empty_and_malformed_rows() {
        let t = infer(&json!(null), "");
        assert_eq!(t.kind, "feature");
        assert_eq!(t.scope, Scope::File);
        assert_eq!(t.context, "read");
        assert_eq!(t.checkable, "new-test");
        assert!(t.inferred);
        let t = infer(&json!({"files": "x", "repo": 3}), "");
        assert_eq!(t.scope, Scope::File);
    }

    #[test]
    fn infer_boundaries() {
        let one = json!({"files": ["a"]});
        let two = json!({"files": ["a", "b"]});
        assert_eq!(infer(&one, "the function foo").scope, Scope::Function);
        assert_eq!(infer(&json!({"files": []}), "fn x").scope, Scope::File);
        assert_eq!(infer(&two, "").scope, Scope::Files);
        assert_eq!(infer(&one, "Test the thing").kind, "test");
        assert_eq!(infer(&one, "Fix crash").kind, "fix");
        assert_eq!(infer(&one, "update readme").kind, "docs");
        assert_eq!(infer(&two, "readme").kind, "feature");
        assert_eq!(infer(&one, "audit it").checkable, "review");
        assert_eq!(infer(&one, "audit the test").checkable, "new-test");
    }

    #[test]
    fn set_rejects_unknown() {
        let mut t = Tags::blank();
        assert!(t.set("kind", "").is_err());
        assert!(t.set("kind", "Fix").is_err());
        assert!(t.set("scope", "file ").is_err());
        assert!(t.set("bogus", "x").is_err());
        assert_eq!(t, Tags::blank());
        assert!(t.set("scope", "cross-repo").is_ok());
        assert_eq!(t.scope, Scope::CrossRepo);
    }

    #[test]
    fn from_json_malformed() {
        let ok = json!({"kind":"fix","scope":"file","context":"read","checkable":"review"});
        assert!(Tags::from_json(&ok).is_ok());
        assert!(Tags::from_json(&json!([])).is_err());
        assert!(Tags::from_json(&json!({})).is_err());
        let mut bad = ok.clone();
        bad["kind"] = json!(5);
        assert!(Tags::from_json(&bad).is_err());
        let mut extra = ok.clone();
        extra["zzz"] = json!(1);
        assert!(Tags::from_json(&extra).unwrap_err().contains("zzz"));
        let mut inf = ok.clone();
        inf["inferred"] = json!("yes");
        assert!(!Tags::from_json(&inf).unwrap().inferred);
    }

    #[test]
    fn json_round_trip() {
        let mut t = infer(&json!({"files": ["a", "b"]}), "refactor");
        assert_eq!(Tags::from_json(&t.to_json()).unwrap(), t);
        t.inferred = false;
        assert!(t.to_json().get("inferred").is_none());
        assert_eq!(Tags::from_json(&t.to_json()).unwrap(), t);
    }

    #[test]
    fn the_kind_comes_from_whole_words() {
        let kind = |brief: &str| infer(&json!({"files": ["a.rs"]}), brief).kind;
        for brief in [
            "Add a report command that prints totals",
            "Import settings and support themes",
            "Add a fixture reader for the prefix table",
            "Extend the debug panel",
        ] {
            assert_eq!(kind(brief), "feature", "{brief}");
        }
        for (brief, want) in [
            ("Port the reader to Rust.", "port"),
            ("The reader is ported from Python", "port"),
            ("Fix: a crash on empty input", "fix"),
            ("Two bugs in the parser", "fix"),
            ("Renaming the module", "refactor"),
        ] {
            assert_eq!(kind(brief), want, "{brief}");
        }
    }
}
