// SPDX-License-Identifier: BSD-3-Clause
//! Prompt styles shared by the bench and prompt select.
use super::{Path, Value, bad, io, json};
use serde::{Deserialize, Serialize};

pub const ROLES: [&str; 4] = ["coder", "reviewer", "tester", "ui-docs"];

pub fn suites(role: &str) -> &'static [&'static str] {
    match role {
        "coder" => crate::bench::CALIBRATION_SUITES,
        "reviewer" => &["role-reviewer"],
        "tester" => &["role-tester"],
        "ui-docs" => &["role-docs"],
        _ => &[],
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Template {
    ShortInstruction,
    DetailedSpec,
    SpecWithExamples,
    Checklist,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Setting {
    pub template: Template,
    pub visible_test: bool,
    pub size: usize,
}

impl Setting {
    pub fn id(self) -> String {
        let name = json!(self.template);
        format!(
            "sweep-{}-{}-{}",
            name.as_str().unwrap(),
            if self.visible_test { "test" } else { "no-test" },
            self.size
        )
    }

    /// Estimate code at three bytes/token, but never allow even one
    /// token per UTF-8 byte to exceed the model window. Keep the brief
    /// and requested test intact. Only optional context can be clipped.
    pub fn render(
        self,
        brief: &str,
        test: Option<&str>,
        context: &str,
        window: usize,
    ) -> io::Result<String> {
        let spec = "Follow the contract below. Respect the specified files and output format. Check boundary cases and verify the result against every requirement.";
        let instruction = match self.template {
            Template::ShortInstruction => "Complete this task.",
            Template::DetailedSpec => spec,
            Template::SpecWithExamples => &format!(
                "{spec}\nExamples of boundary checks: for a length limit n, consider n-1, n and n+1. For an optional field, distinguish missing from empty."
            ),
            Template::Checklist => {
                "1. Identify the required behavior and allowed files.\n2. Check normal and boundary cases.\n3. Produce only the requested changes or findings.\n4. Verify the result."
            }
        };
        let mut prompt = format!("{instruction}\n\n{brief}");
        if self.visible_test {
            let test = test.ok_or_else(|| bad("visible test unavailable"))?;
            prompt.push_str("\n\nVisible test\n");
            prompt.push_str(test);
        }
        let cap = self.size.saturating_mul(3).min(window);
        if brief.trim().is_empty() || prompt.len() > cap {
            return Err(bad("brief and required test do not fit prompt budget"));
        }
        let header = "\n\nReference context\n";
        if !context.is_empty() && cap - prompt.len() > header.len() {
            prompt.push_str(header);
            let end = context.floor_char_boundary((cap - prompt.len()).min(context.len()));
            prompt.push_str(&context[..end]);
        }
        Ok(prompt)
    }
}

pub fn grid(window: usize) -> Vec<Setting> {
    let mut grid = vec![];
    for step in [2_000, 8_000, 32_000, 128_000] {
        for template in [
            Template::ShortInstruction,
            Template::DetailedSpec,
            Template::SpecWithExamples,
            Template::Checklist,
        ] {
            for visible_test in [false, true] {
                grid.push(Setting {
                    template,
                    visible_test,
                    size: step.min(window),
                });
            }
        }
        if step >= window {
            break;
        }
    }
    grid
}

pub fn default_for(tune: &Value, model: &str, row: &Value) -> Option<Setting> {
    let role = match row["role"].as_str().unwrap_or("coder") {
        "review" | "audit" | "auditor" => "reviewer",
        "test" => "tester",
        "ui" | "docs" => "ui-docs",
        other => other,
    };
    serde_json::from_value::<Setting>(tune["prompt_best"][model][role].clone())
        .ok()
        .filter(|s| (1..=128_000).contains(&s.size))
}

pub fn dispatch(
    setting: Setting,
    row: &Value,
    brief: &str,
    repo: Option<&Path>,
    window: usize,
) -> io::Result<Value> {
    let repo = repo.unwrap_or(Path::new(".")).canonicalize()?;
    let read = |name: &str| {
        if !Path::new(name).components().all(|c| {
            matches!(
                c,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        }) {
            return Err(bad("prompt file outside repo"));
        }
        let path = repo.join(name).canonicalize()?;
        if !path.starts_with(&repo) {
            return Err(bad("prompt file outside repo"));
        }
        crate::bench::bounded(&path)
    };
    let test_name = row["test"].as_str();
    let test = if setting.visible_test {
        test_name.map(read).transpose()?
    } else {
        None
    };
    let mut context = String::new();
    for name in row["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if context.len() >= window.min(setting.size.saturating_mul(3)) {
            break;
        }
        if Some(name) != test_name {
            context.push_str(&format!("{name}\n{}\n", read(name)?));
        }
    }
    Ok(json!({"prompt":setting.render(brief,test.as_deref(),&context,window)?}))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "\n\nReference context\n";

    fn short(visible_test: bool, size: usize) -> Setting {
        Setting {
            template: Template::ShortInstruction,
            visible_test,
            size,
        }
    }

    fn base_len(brief: &str) -> usize {
        format!("Complete this task.\n\n{brief}").len()
    }

    const W: usize = 1_000_000;

    fn rn(vt: bool, size: usize, brief: &str, test: Option<&str>, ctx: &str, w: usize) -> R {
        short(vt, size).render(brief, test, ctx, w)
    }

    type R = io::Result<String>;

    fn ok(size: usize, brief: &str, ctx: &str) -> String {
        rn(false, size, brief, None, ctx, W).unwrap()
    }

    fn fails(size: usize, brief: &str, w: usize) -> bool {
        rn(false, size, brief, None, "", w).is_err()
    }

    #[test]
    fn suites_per_role() {
        assert_eq!(suites("reviewer"), &["role-reviewer"]);
        assert_eq!(suites("tester"), &["role-tester"]);
        assert_eq!(suites("ui-docs"), &["role-docs"]);
        assert_eq!(suites("coder"), crate::bench::CALIBRATION_SUITES);
        assert!(suites("").is_empty());
        assert!(suites("Coder").is_empty());
        for r in ROLES {
            assert!(!suites(r).is_empty());
        }
    }

    #[test]
    fn id_formats_each_template() {
        let id = |template, visible_test, size| {
            Setting {
                template,
                visible_test,
                size,
            }
            .id()
        };
        assert_eq!(
            id(Template::ShortInstruction, false, 2000),
            "sweep-short-instruction-no-test-2000"
        );
        assert_eq!(
            id(Template::DetailedSpec, true, 8000),
            "sweep-detailed-spec-test-8000"
        );
        assert_eq!(
            id(Template::SpecWithExamples, true, 7),
            "sweep-spec-with-examples-test-7"
        );
        assert_eq!(
            id(Template::Checklist, false, 0),
            "sweep-checklist-no-test-0"
        );
    }

    #[test]
    fn render_templates_differ_and_start_with_instruction() {
        let mk = |template| Setting {
            template,
            visible_test: false,
            size: 10_000,
        };
        let r = |t| mk(t).render("do it", None, "", W).unwrap();
        let s = r(Template::ShortInstruction);
        let d = r(Template::DetailedSpec);
        let e = r(Template::SpecWithExamples);
        let c = r(Template::Checklist);
        assert_eq!(s, "Complete this task.\n\ndo it");
        assert!(d.starts_with("Follow the contract below."));
        assert!(e.starts_with("Follow the contract below."));
        assert!(e.contains("n-1, n and n+1"));
        assert!(!d.contains("n-1"));
        assert!(c.starts_with("1. Identify"));
        assert!(c.contains("4. Verify the result.\n\ndo it"));
        assert!(d.ends_with("\n\ndo it"));
    }

    #[test]
    fn render_visible_test_included_or_error() {
        let p = rn(true, 1000, "brief", Some("assert x"), "", W);
        assert_eq!(
            p.unwrap(),
            "Complete this task.\n\nbrief\n\nVisible test\nassert x"
        );
        let none = rn(true, 1000, "brief", None, "", W);
        assert!(none.is_err());
        let p = rn(false, 1000, "brief", Some("secret-test"), "", W);
        let p = p.unwrap();
        assert!(!p.contains("secret-test"));
        assert!(!p.contains("Visible test"));
    }

    #[test]
    fn render_empty_or_blank_brief_rejected() {
        assert!(fails(1000, "", W));
        assert!(fails(1000, "  \n\t", W));
        assert!(!fails(1000, "x", W));
    }

    #[test]
    fn render_budget_boundary() {
        for size in [50usize, 77, 120] {
            let cap = size * 3;
            let fixed = base_len("");
            let fit = "b".repeat(cap - fixed);
            assert_eq!(ok(size, &fit, "").len(), cap);
            let over = "b".repeat(cap - fixed + 1);
            assert!(fails(size, &over, W));
        }
    }

    #[test]
    fn render_window_caps_budget() {
        let brief = "b".repeat(100);
        let need = base_len(&brief);
        assert!(!fails(10_000, &brief, need));
        assert!(fails(10_000, &brief, need - 1));
        assert!(fails(10_000, "x", 0));
        assert!(fails(0, "x", 10_000));
        assert!(!fails(usize::MAX, "x", 10_000));
    }

    #[test]
    fn render_required_test_overflow_errors() {
        let big = "t".repeat(300);
        let r = rn(true, 100, "b", Some(&big), "", 10_000);
        assert!(r.is_err());
    }

    #[test]
    fn render_context_clipped_to_budget() {
        let size = 100;
        let cap = size * 3;
        let ctx = "c".repeat(1000);
        let p = ok(size, "b", &ctx);
        assert_eq!(p.len(), cap);
        assert!(p.contains("Reference context\n"));
        assert!(p.ends_with('c'));
        let p = ok(size, "b", "hello");
        assert!(p.ends_with(&format!("{HEADER}hello")));
    }

    #[test]
    fn render_context_header_threshold() {
        let size = 100;
        let cap = size * 3;
        let fixed = base_len("");
        let brief = "b".repeat(cap - fixed - HEADER.len());
        let p = ok(size, &brief, "ctx");
        assert!(!p.contains("Reference context"));
        assert_eq!(p.len(), cap - HEADER.len());
        let brief = "b".repeat(cap - fixed - HEADER.len() - 1);
        let p = ok(size, &brief, "xyz");
        assert!(p.ends_with(&format!("{HEADER}x")));
        assert_eq!(p.len(), cap);
        let p = ok(size, "b", "");
        assert!(!p.contains("Reference context"));
    }

    #[test]
    fn render_context_respects_utf8_boundary() {
        let size = 100;
        let cap = size * 3;
        let fixed = base_len("");
        for room in [21usize, 22, 23, 24, 25] {
            let brief = "b".repeat(cap - fixed - room);
            let ctx = "é".repeat(50);
            let p = ok(size, &brief, &ctx);
            assert!(p.len() <= cap);
            let tail = p.split("Reference context\n").nth(1).unwrap();
            assert_eq!(tail.chars().count(), (room - HEADER.len()) / 2);
            assert!(tail.chars().all(|c| c == 'é'));
        }
    }

    #[test]
    fn grid_covers_all_templates_and_steps() {
        let g = grid(1_000_000);
        assert_eq!(g.len(), 4 * 4 * 2);
        for size in [2_000, 8_000, 32_000, 128_000] {
            assert_eq!(g.iter().filter(|s| s.size == size).count(), 8);
        }
        let ids: std::collections::HashSet<String> = g.iter().map(|s| s.id()).collect();
        assert_eq!(ids.len(), g.len());
        assert!(g.iter().any(|s| s.visible_test));
        assert!(g.iter().any(|s| !s.visible_test));
    }

    #[test]
    fn grid_clamps_to_window_and_stops() {
        let g = grid(5_000);
        assert_eq!(g.len(), 16);
        assert!(g.iter().all(|s| s.size <= 5_000));
        assert_eq!(g.iter().filter(|s| s.size == 5_000).count(), 8);
        let g = grid(2_000);
        assert_eq!(g.len(), 8);
        assert!(g.iter().all(|s| s.size == 2_000));
        assert_eq!(grid(32_000).len(), 24);
        assert_eq!(grid(0).len(), 8);
        assert!(grid(0).iter().all(|s| s.size == 0));
    }

    fn tune(model: &str, role: &str, setting: Value) -> Value {
        json!({"prompt_best": {model: {role: setting}}})
    }

    fn good() -> Value {
        json!({"template":"checklist","visible_test":true,"size":8000})
    }

    #[test]
    fn default_for_reads_setting_and_role_aliases() {
        let want = Setting {
            template: Template::Checklist,
            visible_test: true,
            size: 8000,
        };
        let get = |role: &str, row: Value| default_for(&tune("m", role, good()), "m", &row);
        assert_eq!(get("coder", json!({})), Some(want));
        assert_eq!(get("coder", json!({"role":"coder"})), Some(want));
        for (alias, role) in [
            ("review", "reviewer"),
            ("audit", "reviewer"),
            ("auditor", "reviewer"),
            ("test", "tester"),
            ("ui", "ui-docs"),
            ("docs", "ui-docs"),
            ("reviewer", "reviewer"),
            ("custom", "custom"),
        ] {
            let got = get(role, json!({"role":alias}));
            assert_eq!(got, Some(want), "{alias}");
        }
        assert_eq!(get("review", json!({"role":"review"})), None);
        assert_eq!(get("coder", json!({"role":5})), Some(want));
    }

    #[test]
    fn default_for_missing_or_malformed() {
        let row = json!({});
        let none = |t: Value, m: &str| default_for(&t, m, &row);
        assert_eq!(none(json!({}), "m"), None);
        assert_eq!(none(Value::Null, "m"), None);
        assert_eq!(none(tune("m", "coder", good()), "other"), None);
        assert_eq!(none(tune("m", "tester", good()), "m"), None);
        let bad_tpl = json!({"template":"nope","visible_test":true,"size":8000});
        assert_eq!(none(tune("m", "coder", bad_tpl), "m"), None);
        let missing = json!({"template":"checklist","size":8000});
        assert_eq!(none(tune("m", "coder", missing), "m"), None);
        let strsize = json!({"template":"checklist","visible_test":true,"size":"8000"});
        assert_eq!(none(tune("m", "coder", strsize), "m"), None);
    }

    #[test]
    fn default_for_size_bounds() {
        let sized = |n: i64| json!({"template":"checklist","visible_test":false,"size":n});
        let row = json!({});
        let get = |n: i64| default_for(&tune("m", "coder", sized(n)), "m", &row);
        assert_eq!(get(0), None);
        assert_eq!(get(-1), None);
        assert_eq!(get(1).map(|s| s.size), Some(1));
        assert_eq!(get(128_000).map(|s| s.size), Some(128_000));
        assert_eq!(get(128_001), None);
        assert_eq!(get(4_321).map(|s| s.size), Some(4_321));
    }

    #[test]
    fn dispatch_rejects_paths_outside_repo() {
        let run = |vt: bool, row: Value| dispatch(short(vt, 1000), &row, "b", None, 10_000);
        assert!(run(true, json!({"test":"../escape.txt"})).is_err());
        assert!(run(true, json!({"test":"/etc/passwd"})).is_err());
        assert!(run(false, json!({"files":["../escape.txt"]})).is_err());
        assert!(run(false, json!({"files":["a/../../x.txt"]})).is_err());
    }

    #[test]
    fn dispatch_visible_test_missing_in_row_errors() {
        let row = json!({"files":[]});
        let r = dispatch(short(true, 1000), &row, "b", None, 10_000);
        assert!(r.is_err());
    }

    #[test]
    fn dispatch_without_files_renders_brief_only() {
        let s = short(false, 1000);
        let empty = json!({});
        let out = dispatch(s, &empty, "my brief", None, 10_000).unwrap();
        assert_eq!(out["prompt"], "Complete this task.\n\nmy brief");
        let row = json!({"files": "notalist", "test": "ignored.txt"});
        let out = dispatch(s, &row, "other", None, 10_000).unwrap();
        assert_eq!(out["prompt"], "Complete this task.\n\nother");
        assert!(dispatch(s, &empty, " ", None, 10_000).is_err());
    }
}
