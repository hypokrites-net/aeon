// SPDX-License-Identifier: BSD-3-Clause
//! A1-PROMPT compiler (T621): one source brief -> one tier prompt.
//! T1 = the brief unchanged; T2 = about 300 words, the named file and the
//! failing test inlined; T3 = about 150 words, one function, exact code and
//! test, a worked example, edits in the CLI's own edit format, a low reasoning budget.
//! Rules (tests, undo check, SMF block) are not written into T2/T3 text: the
//! dispatch script and tools/accept-gate.sh enforce them. A task too wide for
//! the tier, or whose text exceeds the tier's word limit, is refused with
//! `split` or `route-up` advice (exit 2), never truncated.

use super::tags::Tags;
use super::tiers::Tier;
use serde_json::{Value, json};
use std::path::Path;

/// The shipped templates (templates/prompt/<tier>-v<N>.md).
pub const TEMPLATES: &[&str] = &[
    include_str!("../../templates/prompt/T1-v1.md"),
    include_str!("../../templates/prompt/T2-v1.md"),
    include_str!("../../templates/prompt/T3-v1.md"),
];

#[derive(Debug, Clone)]
pub struct Template {
    pub tier: Tier,
    pub version: u32,
    pub max_words: usize,
    pub edit_format: String,
    pub reasoning: String,
    pub body: String,
}

impl Template {
    pub fn id(&self) -> String {
        format!("{}-v{}", self.tier.name(), self.version)
    }
}

pub fn parse_template(text: &str) -> Result<Template, String> {
    let text = text.replace("\r\n", "\n");
    let (head, body) = text
        .split_once("\n---\n")
        .ok_or("template has no --- header line")?;
    let get = |k: &str| {
        head.lines()
            .find_map(|l| l.strip_prefix(k)?.strip_prefix(':'))
            .map(|v| v.trim().to_owned())
            .ok_or(format!("template header lacks {k}"))
    };
    let tier = match get("tier")?.as_str() {
        "T1" => Tier::T1,
        "T2" => Tier::T2,
        "T3" => Tier::T3,
        t => return Err(format!("template tier {t} unknown")),
    };
    let num = |v: String| v.parse::<usize>().map_err(|e| format!("{v}: {e}"));
    Ok(Template {
        tier,
        version: get("version")?
            .parse::<u32>()
            .map_err(|e| format!("version: {e}"))?,
        max_words: num(get("max_words")?)?,
        edit_format: get("edit_format")?,
        reasoning: get("reasoning")?,
        body: body.to_owned(),
    })
}

/// The newest template of a tier.
pub fn template(tier: Tier) -> Template {
    TEMPLATES
        .iter()
        .map(|t| parse_template(t).expect("shipped template"))
        .filter(|t| t.tier == tier)
        .max_by_key(|t| t.version)
        .expect("a template per tier")
}

/// Scaffolding level (0-10) to tier when no tier is given: 0-3 T1, 4-6 T2, 7-10 T3.
pub fn tier_for_level(level: u8) -> Tier {
    match level {
        0..=3 => Tier::T1,
        4..=6 => Tier::T2,
        _ => Tier::T3,
    }
}

/// Words of prose: fenced code blocks (inlined files, tests) do not count.
pub fn prose_words(text: &str) -> usize {
    let mut fenced = false;
    let mut n = 0;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if !fenced {
            n += line.split_whitespace().count();
        }
    }
    n
}

/// Sentences that state rules the gate enforces, dropped from T2/T3 goals.
const RULE_WORDS: &[&str] = &[
    "smf",
    "undo check",
    "undo-check",
    "0bsd",
    "auth hold",
    "no new dependencies",
    "test-specific",
    "never start processes",
    "readme",
    "skill/skill.md",
    "specs/",
    "worktree",
];

/// The brief's goal for T2/T3: its prose minus the title and rule sentences.
pub fn goal(brief: &str) -> String {
    let body: Vec<&str> = brief
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect();
    let text = body.join(" ");
    let mut out = Vec::new();
    for s in text.split_inclusive(". ") {
        let low = s.to_lowercase();
        if !RULE_WORDS.iter().any(|w| low.contains(w)) && !s.trim().is_empty() {
            out.push(s.trim());
        }
    }
    out.join(" ")
}

fn fence(path: &str, text: &str) -> String {
    let lang = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    format!("```{lang}\n{}\n```", text.trim_end_matches('\n'))
}

/// One compile request.
pub struct Request<'a> {
    pub task: &'a str,
    pub row: &'a Value,
    pub brief: &'a str,
    pub tags: &'a Tags,
    pub tier: Tier,
    pub level: Option<u8>,
    /// The repo the row's files and test are read from.
    pub repo: Option<&'a Path>,
    /// A template id of this tier (A/B selection or `--template`); else the newest.
    pub template: Option<&'a str>,
}

fn refuse(req: &Request, advice: &str, route_to: Option<Tier>, reason: String) -> Value {
    json!({
        "task": req.task,
        "tier": req.tier.name(),
        "refused": true,
        "advice": advice,
        "route_to": route_to.map(Tier::name),
        "reason": reason,
        "prompt_class": req.tags.to_json(),
    })
}

/// The next tier up, if any.
fn up(t: Tier) -> Option<Tier> {
    match t {
        Tier::T1 => None,
        Tier::T2 => Some(Tier::T1),
        Tier::T3 => Some(Tier::T2),
    }
}

/// Ok(document with `prompt`) or Err(refusal document, exit 2).
pub fn compile(req: &Request) -> Result<Value, Value> {
    let tpl = req
        .template
        .and_then(super::ab::template_by_id)
        .filter(|t| t.tier == req.tier)
        .unwrap_or_else(|| template(req.tier));
    if req.tags.scope > req.tier.max_scope() {
        let fits = [Tier::T3, Tier::T2, Tier::T1]
            .into_iter()
            .find(|t| *t < req.tier && req.tags.scope <= t.max_scope());
        return Err(refuse(
            req,
            "route-up",
            fits,
            format!(
                "scope {} is wider than {} takes ({}); route up, or split into {}-sized tasks",
                req.tags.scope.name(),
                req.tier.name(),
                req.tier.max_scope().name(),
                req.tier.max_scope().name()
            ),
        ));
    }
    let prompt = if req.tier == Tier::T1 {
        tpl.body
            .trim_end_matches('\n')
            .replace("{{brief}}", req.brief)
    } else {
        let files: Vec<&str> = req.row["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let Some(file) = files.first().copied() else {
            return Err(refuse(
                req,
                "route-up",
                up(req.tier),
                format!(
                    "{} inlines the named file; the row names none",
                    req.tier.name()
                ),
            ));
        };
        let repo = req.repo.unwrap_or(Path::new("."));
        let read = |p: &str| -> Result<String, Value> {
            if p.contains("..") {
                return Err(refuse(
                    req,
                    "route-up",
                    up(req.tier),
                    format!("{p}: path leaves the repo"),
                ));
            }
            crate::bounded::read_text(&repo.join(p), crate::bounded::STATE_MAX).map_err(|e| {
                refuse(
                    req,
                    "route-up",
                    up(req.tier),
                    format!("{p}: cannot inline: {e}"),
                )
            })
        };
        let code = fence(file, &read(file)?);
        let test = match req.row["test"].as_str() {
            Some(t) => format!("{t}\n{}", fence(t, &read(t)?)),
            None => "(none named: add one beside the change)".to_owned(),
        };
        tpl.body
            .replace("{{task}}", req.task)
            .replace("{{file}}", file)
            .replace("{{goal}}", &goal(req.brief))
            .replace("{{files}}", &code)
            .replace("{{test}}", &test)
    };
    let words = prose_words(&prompt);
    if tpl.max_words > 0 && words > tpl.max_words {
        return Err(refuse(
            req,
            "split",
            up(req.tier),
            format!(
                "{} words exceed {}'s {}; split the brief (or route up)",
                words,
                tpl.id(),
                tpl.max_words
            ),
        ));
    }
    Ok(json!({
        "task": req.task,
        "tier": req.tier.name(),
        "level": req.level,
        "template_version": tpl.id(),
        "prompt_class": req.tags.to_json(),
        "edit_format": tpl.edit_format,
        "reasoning_budget": tpl.reasoning,
        "words": words,
        "max_words": (tpl.max_words > 0).then_some(tpl.max_words),
        "prompt": prompt,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tpl_text(tier: &str, version: &str, max_words: &str, body: &str) -> String {
        format!(
            "tier: {tier}\nversion: {version}\nmax_words: {max_words}\nedit_format: search_replace\nreasoning: low\n---\n{body}"
        )
    }

    #[test]
    fn parse_template_reads_all_fields() {
        let t = parse_template(&tpl_text("T2", "3", "300", "hello")).unwrap();
        assert_eq!(t.tier, Tier::T2);
        assert_eq!(t.version, 3);
        assert_eq!(t.max_words, 300);
        assert_eq!(t.edit_format, "search_replace");
        assert_eq!(t.reasoning, "low");
        assert_eq!(t.body, "hello");
    }

    #[test]
    fn parse_template_handles_crlf() {
        let text = "tier: T1\r\nversion: 1\r\nmax_words: 0\r\nedit_format: x\r\nreasoning: y\r\n---\r\nbody\r\n";
        let t = parse_template(text).unwrap();
        assert_eq!(t.tier, Tier::T1);
        assert_eq!(t.body, "body\n");
    }

    #[test]
    fn parse_template_rejects_missing_separator() {
        assert!(parse_template("tier: T1\nversion: 1").is_err());
    }

    #[test]
    fn parse_template_rejects_unknown_tier() {
        assert!(parse_template(&tpl_text("T9", "1", "0", "b")).is_err());
    }

    #[test]
    fn parse_template_rejects_missing_field() {
        let text = "tier: T1\nversion: 1\nmax_words: 0\nedit_format: x\n---\nb";
        assert!(parse_template(text).is_err());
    }

    #[test]
    fn parse_template_rejects_bad_number() {
        assert!(parse_template(&tpl_text("T1", "abc", "0", "b")).is_err());
        assert!(parse_template(&tpl_text("T1", "1", "-1", "b")).is_err());
    }

    #[test]
    fn parse_template_rejects_version_overflow() {
        // 2^32 does not fit in u32; it must be refused, not truncated to 0.
        assert!(parse_template(&tpl_text("T1", "4294967296", "0", "b")).is_err());
    }

    #[test]
    fn parse_template_accepts_empty_body() {
        let t = parse_template(&tpl_text("T3", "1", "0", "")).unwrap();
        assert_eq!(t.body, "");
    }

    #[test]
    fn parse_template_splits_at_first_separator() {
        let text = "tier: T1\nversion: 1\nmax_words: 0\nedit_format: x\nreasoning: y\n---\nbody\n---\nmore";
        let t = parse_template(text).unwrap();
        assert_eq!(t.body, "body\n---\nmore");
    }

    #[test]
    fn template_id_formats_tier_and_version() {
        let t = Template {
            tier: Tier::T3,
            version: 7,
            max_words: 0,
            edit_format: "x".into(),
            reasoning: "y".into(),
            body: String::new(),
        };
        assert_eq!(t.id(), "T3-v7");
    }

    #[test]
    fn shipped_templates_cover_every_tier() {
        assert_eq!(TEMPLATES.len(), 3);
        for tier in [Tier::T1, Tier::T2, Tier::T3] {
            let t = template(tier);
            assert_eq!(t.tier, tier);
            assert!(t.id().starts_with(tier.name()));
        }
    }

    #[test]
    fn shipped_templates_fit_their_word_limit() {
        for tier in [Tier::T1, Tier::T2, Tier::T3] {
            let t = template(tier);
            if t.max_words > 0 {
                let body_words = prose_words(&t.body);
                assert!(
                    body_words < t.max_words,
                    "{} body is {body_words} words, limit {}",
                    t.id(),
                    t.max_words
                );
            }
        }
    }

    #[test]
    fn tier_for_level_maps_boundaries() {
        assert_eq!(tier_for_level(0), Tier::T1);
        assert_eq!(tier_for_level(3), Tier::T1);
        assert_eq!(tier_for_level(4), Tier::T2);
        assert_eq!(tier_for_level(6), Tier::T2);
        assert_eq!(tier_for_level(7), Tier::T3);
        assert_eq!(tier_for_level(10), Tier::T3);
        assert_eq!(tier_for_level(11), Tier::T3);
        assert_eq!(tier_for_level(255), Tier::T3);
    }

    #[test]
    fn prose_words_ignores_fenced_blocks() {
        assert_eq!(prose_words(""), 0);
        assert_eq!(prose_words("one two three"), 3);
        assert_eq!(prose_words("```\ncode here\n```"), 0);
        assert_eq!(prose_words("a b\n```\nc d\n```\ne f"), 4);
        assert_eq!(prose_words("```rust\nfn main() {}\n```"), 0);
        assert_eq!(prose_words("a\n  ```\ncode\n  ```\nb"), 2);
    }

    #[test]
    fn prose_words_counts_unclosed_fence_as_code() {
        assert_eq!(prose_words("a b\n```\nc d"), 2);
    }

    #[test]
    fn goal_drops_title_and_rule_sentences() {
        assert_eq!(goal(""), "");
        assert_eq!(goal("# Title\nDo the thing."), "Do the thing.");
        assert_eq!(
            goal("Do the thing. The undo check must pass. More."),
            "Do the thing. More."
        );
        assert_eq!(goal("No new dependencies. Add feature."), "Add feature.");
        assert_eq!(goal("SMF block required. Real goal."), "Real goal.");
        assert_eq!(goal("Update the readme. Add feature."), "Add feature.");
    }

    #[test]
    fn goal_keeps_undo_as_a_goal_word() {
        assert_eq!(goal("Fix the undo bug."), "Fix the undo bug.");
    }

    #[test]
    fn goal_drops_undo_check_rule_sentence() {
        assert_eq!(
            goal("Add a parser. The undo check must pass. Handle errors."),
            "Add a parser. Handle errors."
        );
        assert_eq!(
            goal("Add a parser. The undo-check must pass. Handle errors."),
            "Add a parser. Handle errors."
        );
    }

    #[test]
    fn goal_handles_brief_without_periods() {
        assert_eq!(goal("Add a parser"), "Add a parser");
    }

    #[test]
    fn up_walks_toward_t1() {
        assert_eq!(up(Tier::T1), None);
        assert_eq!(up(Tier::T2), Some(Tier::T1));
        assert_eq!(up(Tier::T3), Some(Tier::T2));
    }

    #[test]
    fn fence_uses_extension_as_language() {
        assert_eq!(fence("a.rs", "code\n"), "```rs\ncode\n```");
        assert_eq!(fence("a", "code"), "```\ncode\n```");
        assert_eq!(fence("a.md", "x\n\n"), "```md\nx\n```");
    }

    fn mk_tags(kind: &str, scope: &str, context: &str, checkable: &str) -> Tags {
        Tags::from_json(&json!({
            "kind": kind,
            "scope": scope,
            "context": context,
            "checkable": checkable,
        }))
        .unwrap()
    }

    fn temp_repo(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aeon-compile-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn compile_t1_returns_brief_unchanged() {
        let t = mk_tags("feature", "file", "read", "new-test");
        let row = json!({});
        let req = Request {
            task: "T1",
            row: &row,
            brief: "Do the thing.",
            tags: &t,
            tier: Tier::T1,
            level: Some(2),
            repo: None,
            template: None,
        };
        let out = compile(&req).unwrap();
        assert_eq!(out["tier"], "T1");
        assert_eq!(out["level"], 2);
        assert!(out["prompt"].as_str().unwrap().contains("Do the thing."));
    }

    #[test]
    fn compile_t1_keeps_rule_sentences_in_brief() {
        let t = mk_tags("feature", "file", "read", "new-test");
        let row = json!({});
        let req = Request {
            task: "T1",
            row: &row,
            brief: "Do it. The undo check must pass.",
            tags: &t,
            tier: Tier::T1,
            level: Some(1),
            repo: None,
            template: None,
        };
        let out = compile(&req).unwrap();
        assert!(
            out["prompt"]
                .as_str()
                .unwrap()
                .contains("The undo check must pass.")
        );
    }

    #[test]
    fn compile_accepts_no_level() {
        let t = mk_tags("feature", "file", "read", "new-test");
        let row = json!({});
        let req = Request {
            task: "T1",
            row: &row,
            brief: "Do it.",
            tags: &t,
            tier: Tier::T1,
            level: None,
            repo: None,
            template: None,
        };
        let out = compile(&req).unwrap();
        assert!(out["level"].is_null());
    }

    #[test]
    fn compile_unknown_template_falls_back_to_newest() {
        let t = mk_tags("feature", "file", "read", "new-test");
        let row = json!({});
        let req = Request {
            task: "T1",
            row: &row,
            brief: "Do it.",
            tags: &t,
            tier: Tier::T1,
            level: Some(1),
            repo: None,
            template: Some("T1-v999"),
        };
        let out = compile(&req).unwrap();
        assert_eq!(out["template_version"], "T1-v1");
    }

    #[test]
    fn compile_refuses_scope_too_wide_for_tier() {
        let t = mk_tags("feature", "files", "read", "new-test");
        let row = json!({"files": ["a.rs"]});
        let req = Request {
            task: "T3",
            row: &row,
            brief: "Do it.",
            tags: &t,
            tier: Tier::T3,
            level: Some(8),
            repo: None,
            template: None,
        };
        let err = compile(&req).unwrap_err();
        assert_eq!(err["refused"], true);
        assert_eq!(err["advice"], "route-up");
    }

    #[test]
    fn compile_refuses_t2_without_files() {
        let t = mk_tags("feature", "file", "read", "new-test");
        let row = json!({});
        let req = Request {
            task: "T2",
            row: &row,
            brief: "Do it.",
            tags: &t,
            tier: Tier::T2,
            level: Some(5),
            repo: None,
            template: None,
        };
        let err = compile(&req).unwrap_err();
        assert_eq!(err["refused"], true);
        assert_eq!(err["advice"], "route-up");
    }

    #[test]
    fn compile_refuses_t2_with_non_array_files() {
        let t = mk_tags("feature", "file", "read", "new-test");
        let row = json!({"files": "a.rs"});
        let req = Request {
            task: "T2",
            row: &row,
            brief: "Do it.",
            tags: &t,
            tier: Tier::T2,
            level: Some(5),
            repo: None,
            template: None,
        };
        let err = compile(&req).unwrap_err();
        assert_eq!(err["refused"], true);
    }

    #[test]
    fn compile_refuses_path_leaving_repo() {
        let dir = temp_repo("escape");
        let t = mk_tags("feature", "file", "read", "new-test");
        let row = json!({"files": ["../outside.rs"]});
        let req = Request {
            task: "T2",
            row: &row,
            brief: "Do it.",
            tags: &t,
            tier: Tier::T2,
            level: Some(5),
            repo: Some(&dir),
            template: None,
        };
        let err = compile(&req).unwrap_err();
        assert_eq!(err["refused"], true);
        assert!(err["reason"].as_str().unwrap().contains("leaves the repo"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compile_refuses_test_path_leaving_repo() {
        let dir = temp_repo("testescape");
        fs::write(dir.join("a.rs"), "fn a() {}\n").unwrap();
        let t = mk_tags("feature", "file", "read", "new-test");
        let row = json!({"files": ["a.rs"], "test": "../outside.rs"});
        let req = Request {
            task: "T2",
            row: &row,
            brief: "Do it.",
            tags: &t,
            tier: Tier::T2,
            level: Some(5),
            repo: Some(&dir),
            template: None,
        };
        let err = compile(&req).unwrap_err();
        assert_eq!(err["refused"], true);
        assert!(err["reason"].as_str().unwrap().contains("leaves the repo"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compile_refuses_missing_file() {
        let dir = temp_repo("missing");
        let t = mk_tags("feature", "file", "read", "new-test");
        let row = json!({"files": ["nope.rs"]});
        let req = Request {
            task: "T2",
            row: &row,
            brief: "Do it.",
            tags: &t,
            tier: Tier::T2,
            level: Some(5),
            repo: Some(&dir),
            template: None,
        };
        let err = compile(&req).unwrap_err();
        assert_eq!(err["refused"], true);
        assert!(err["reason"].as_str().unwrap().contains("cannot inline"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compile_t2_inlines_file_and_test() {
        let dir = temp_repo("t2");
        fs::write(dir.join("a.rs"), "fn a() {}\n").unwrap();
        fs::write(dir.join("a_test.rs"), "fn t() {}\n").unwrap();
        let t = mk_tags("feature", "file", "read", "new-test");
        let row = json!({"files": ["a.rs"], "test": "a_test.rs"});
        let req = Request {
            task: "T2",
            row: &row,
            brief: "Add.",
            tags: &t,
            tier: Tier::T2,
            level: Some(5),
            repo: Some(&dir),
            template: None,
        };
        let out = compile(&req).unwrap();
        let prompt = out["prompt"].as_str().unwrap();
        assert!(prompt.contains("fn a() {}"));
        assert!(prompt.contains("fn t() {}"));
        assert!(prompt.contains("a.rs"));
        assert_eq!(out["tier"], "T2");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compile_t2_inlines_only_first_file() {
        let dir = temp_repo("first");
        fs::write(dir.join("a.rs"), "fn a() {}\n").unwrap();
        fs::write(dir.join("b.rs"), "fn b() {}\n").unwrap();
        let t = mk_tags("feature", "file", "read", "new-test");
        let row = json!({"files": ["a.rs", "b.rs"]});
        let req = Request {
            task: "T2",
            row: &row,
            brief: "Add.",
            tags: &t,
            tier: Tier::T2,
            level: Some(5),
            repo: Some(&dir),
            template: None,
        };
        let out = compile(&req).unwrap();
        let prompt = out["prompt"].as_str().unwrap();
        assert!(prompt.contains("fn a() {}"));
        assert!(!prompt.contains("fn b() {}"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compile_t2_without_test_says_none_named() {
        let dir = temp_repo("notest");
        fs::write(dir.join("a.rs"), "fn a() {}\n").unwrap();
        let t = mk_tags("feature", "file", "read", "new-test");
        let row = json!({"files": ["a.rs"]});
        let req = Request {
            task: "T2",
            row: &row,
            brief: "Add.",
            tags: &t,
            tier: Tier::T2,
            level: Some(5),
            repo: Some(&dir),
            template: None,
        };
        let out = compile(&req).unwrap();
        assert!(
            out["prompt"]
                .as_str()
                .unwrap()
                .contains("(none named: add one beside the change)")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compile_t2_goal_drops_rule_sentences() {
        let dir = temp_repo("rules");
        fs::write(dir.join("a.rs"), "fn a() {}\n").unwrap();
        let t = mk_tags("feature", "file", "read", "new-test");
        let row = json!({"files": ["a.rs"]});
        let req = Request {
            task: "T2",
            row: &row,
            brief: "Add a. The undo check must pass.",
            tags: &t,
            tier: Tier::T2,
            level: Some(5),
            repo: Some(&dir),
            template: None,
        };
        let out = compile(&req).unwrap();
        let prompt = out["prompt"].as_str().unwrap();
        assert!(prompt.contains("Add a."));
        assert!(!prompt.contains("The undo check must pass."));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compile_t3_accepts_function_scope() {
        let dir = temp_repo("t3");
        fs::write(dir.join("a.rs"), "fn a() {}\n").unwrap();
        let t = mk_tags("fix", "function", "self-contained", "failing-test");
        let row = json!({"files": ["a.rs"], "test": "a.rs"});
        let req = Request {
            task: "T3",
            row: &row,
            brief: "Fix.",
            tags: &t,
            tier: Tier::T3,
            level: Some(8),
            repo: Some(&dir),
            template: None,
        };
        let out = compile(&req).unwrap();
        assert_eq!(out["tier"], "T3");
        let _ = fs::remove_dir_all(&dir);
    }
}
