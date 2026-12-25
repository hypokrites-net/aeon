// SPDX-License-Identifier: BSD-3-Clause
use super::*;

pub(super) fn raw_source(id: &str) -> bool {
    matches!(id, "natural-plan" | "accessibility-fix")
}

pub(super) fn origin(id: &str) -> &'static str {
    match id {
        "own" | "pages" | "mutants" => "own",
        _ => "public",
    }
}

pub(super) fn raw_items(
    s: &Value,
    files: &BTreeMap<String, Vec<u8>>,
    report: &mut Value,
    mut collect: impl FnMut(Value) -> io::Result<()>,
) -> io::Result<()> {
    let source = string(s, "id");
    let by = string(s, "attribution");
    let public_by = string(s, "public_by");
    date(public_by)?;
    if s["spdx"] != "CC-BY-4.0" || s["bundled"] != false || by.is_empty() {
        return Err(invalid());
    }
    licence::verdict(by, string(s, "spdx")).map_err(io::Error::other)?;
    for field in ["attribution", "spdx", "licence_url", "public_by"] {
        report[field] = s[field].clone();
    }
    let role = s["roles"][0].as_str().ok_or_else(invalid)?;
    let mut add = |file: &str, id: &str, result: Result<Value, String>| {
        bump(&mut report["read"]);
        let mut t = match result {
            Ok(t) if !id.trim().is_empty() => t,
            other => {
                let reason = other.err().unwrap_or_else(|| "missing id".into());
                bump(&mut report["dropped"][reason]);
                return Ok(());
            }
        };
        let upstream = format!("{file}/{id}/{role}/0");
        let scope = match string(&t, "size") {
            "small" => "S1",
            "medium" => "S2",
            "large" => "S3",
            _ => return Err(invalid()),
        };
        t["scope"] = json!(scope);
        t["difficulty"] = json!({"prior":scope,"source_label":t["size"],"measured":null});
        t["id"] = json!(sha256(
            json!([source, upstream, s["version"]])
                .to_string()
                .as_bytes()
        ));
        t["upstream_id"] = json!(upstream);
        t["source"] = json!(source);
        t["source_version"] = s["version"].clone();
        t["upstream_licence"] = s["spdx"].clone();
        t["age"] = json!(format!("public-by-{public_by}"));
        t["role"] = json!(role);
        t["type"] = s["types"][0].clone();
        t["answer_check"] = json!({"kind":s["answer_check"][role]});
        collect(t)
    };
    let get = |name: &str| files.get(name).ok_or_else(invalid);
    if source == "natural-plan" {
        for file in [
            "trip_planning.json",
            "meeting_planning.json",
            "calendar_scheduling.json",
        ] {
            let rows: BTreeMap<String, Value> = serde_json::from_slice(get(file)?)?;
            for (id, row) in rows {
                add(file, &id, plans::item(file, &row))?;
            }
        }
    } else {
        for line in get("tasks.jsonl")?
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
        {
            match serde_json::from_slice::<Value>(line) {
                Ok(row) => add("tasks.jsonl", string(&row, "id"), pages::item(&row))?,
                Err(_) => add("tasks.jsonl", "", Err("invalid JSON".into()))?,
            }
        }
    }
    Ok(())
}

pub fn scope(row: &Value) -> (String, [usize; 5]) {
    let mut names = BTreeSet::new();
    for line in string(row, "patch").lines() {
        if let Some(path) = line
            .strip_prefix("+++ b/")
            .or_else(|| line.strip_prefix("--- a/"))
        {
            names.insert(path);
        }
    }
    if names.is_empty() {
        names.extend(
            row["files"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str),
        );
    }
    if names.is_empty()
        && let Some(file) = row["file"].as_str()
    {
        names.insert(file);
    }
    let systems = names
        .iter()
        .map(|p| p.split_once('/').map_or("", |v| v.0))
        .collect::<BTreeSet<_>>();
    let flag = |k: &str| row[k] == true;
    let parts = [
        match names.len() {
            _ if flag("new_package") => 3,
            1 => 0,
            2..=3 => 1,
            0 | 4..=8 => 2,
            _ => 3,
        },
        if flag("multi_repo") || flag("new_repo") {
            2
        } else {
            usize::from(systems.len() > 1)
        },
        if flag("network") || flag("hardware") || flag("credentials") || flag("terms") {
            2
        } else {
            usize::from(flag("oracle") || flag("suite") || flag("wsl"))
        },
        if flag("open") {
            2
        } else {
            usize::from(
                names.is_empty()
                    || flag("area")
                    || string(row, "task").split_whitespace().count() > 260,
            )
        },
        if flag("benchmark") || flag("two_platforms") || flag("human") {
            2
        } else {
            usize::from(
                flag("report")
                    || flag("regression")
                    || row["PASS_TO_PASS"]
                        .as_array()
                        .is_some_and(|a| !a.is_empty()),
            )
        },
    ];
    (
        format!("S{}", 1 + (parts.iter().sum::<usize>() / 2).min(4)),
        parts,
    )
}

fn reverse(patch: &str, kind: &str) -> Option<(String, Value, Value)> {
    let (mut diff, mut defects, mut file, mut n, mut functions) =
        (String::new(), vec![], "", 0u32, BTreeSet::new());
    let mut lines = patch.lines().peekable();
    while let Some(l) = lines.next() {
        if let Some(old) = l.strip_prefix("--- ")
            && lines.peek()?.starts_with("+++ ")
        {
            let new = lines.next()?.strip_prefix("+++ ")?;
            file = old.strip_prefix("a/").or_else(|| new.strip_prefix("b/"))?;
            diff += &format!(
                "--- {}\n+++ {}\n",
                new.replacen("b/", "a/", 1),
                old.replacen("a/", "b/", 1)
            );
        } else if let Some(h) = l.strip_prefix("@@ -") {
            let (ranges, tail) = h.split_once(" @@")?;
            let (a, b) = ranges.split_once(" +")?;
            n = a.split(',').next()?.parse().ok()?;
            if !tail.trim().is_empty() {
                functions.insert(tail.trim());
            }
            diff += &format!("@@ -{b} +{a} @@{tail}\n");
        } else if l.starts_with(['+', '-', ' ', '\\']) {
            let sign = match l.as_bytes()[0] {
                b'-' => {
                    defects.push(json!({"file":file,"line":n.max(1),"kind":kind}));
                    '+'
                }
                b'+' => '-',
                c => c as char,
            };
            if matches!(sign, '+' | ' ') {
                n = n.checked_add(1)?
            }
            diff += &format!("{sign}{}\n", &l[1..]);
        }
    }
    if file.is_empty() {
        return None;
    }
    if defects.is_empty() {
        defects.push(json!({"file":file,"line":n.max(1),"kind":kind}))
    }
    Some((diff, json!(defects), json!(functions)))
}

fn strip(text: &str, case: &str) -> String {
    let mut out = String::new();
    let mut word = String::new();
    for c in text.chars().chain(['\0']) {
        if c.is_ascii_alphanumeric() || c == '_' {
            word.push(c);
            continue;
        }
        let lower = word.to_lowercase();
        if ["good", "bad", "cwe", "testcase", case]
            .iter()
            .any(|v| !v.is_empty() && lower.contains(v))
        {
            out += &format!("unit_{:016x}", super::super::fnv1a(word.as_bytes()));
        } else {
            out += &word
        }
        word.clear();
        if c != '\0' {
            out.push(c)
        }
    }
    out
}

fn scrub(v: &mut Value, case: &str) {
    match v {
        Value::String(s) => *s = strip(s, case),
        Value::Array(a) => a.iter_mut().for_each(|v| scrub(v, case)),
        Value::Object(o) => o.values_mut().for_each(|v| scrub(v, case)),
        _ => {}
    }
}

const RULES: [(&str, &str, &str); 8] = [
    (
        "missing_section",
        "# Install",
        "Require a Usage section after Install",
    ),
    ("wrong_value", "Limit: 10", "Limit must be 20"),
    (
        "inconsistent_label",
        "Click Save, then Store",
        "Use Save for both actions",
    ),
    (
        "broken_link",
        "[More](#missing-target)",
        "Local links must resolve",
    ),
    (
        "accessibility_label",
        "<button></button>",
        "Buttons need an accessible name",
    ),
    (
        "heading_order",
        "<h1>Help</h1><h3>FAQ</h3>",
        "Do not skip heading levels",
    ),
    (
        "missing_alt",
        "<img src=\"icon.png\">",
        "Images require alt text",
    ),
    (
        "contrast",
        "<p style=\"color:white;background:white\">Help</p>",
        "Foreground must contrast with background",
    ),
];

pub fn expand(s: &Value, input: &Value, seed: u64) -> Vec<Value> {
    let source = string(s, "id");
    let mut row = input.clone();
    if source.starts_with("juliet") {
        let case = string(input, "case").to_lowercase();
        scrub(&mut row, &case);
    }
    let r = &row;
    let raw = string(r, "id");
    let mut result = vec![];
    let (scope, parts) = scope(r);
    let draw = super::super::fnv1a(format!("{seed}/{raw}").as_bytes()) as usize;
    for role in s["roles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let mut check = string(&s["answer_check"], role);
        let ty = match role {
            "coder" => s["types"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .find(|t| r["type"].is_null() || r["type"] == *t)
                .unwrap_or(""),
            "tester" => "tests",
            "ui-docs" => "docs-ui",
            _ => "audit",
        };
        if ty.is_empty() {
            continue;
        }
        let mut human = &r["human_time"];
        let mut label = &r["source_label"];
        if source == "swe-verified" && human.is_null() {
            human = &r["difficulty"]
        }
        if source != "swe-verified" && label.is_null() {
            label = &r["difficulty"]
        }
        let mut t = json!({
            "source":source,"source_version":s["version"],"role":role,"type":ty,
            "scope":scope,"scope_parts":parts,"language":r["language"],"task":r["task"],
            "size":"small","skill":if role=="tester"{"test"}else if role=="coder"{"code"}else{"review"},
            "item_date":r[string(s,"date_field")],
            "difficulty":{"prior":scope,"human_time":human,"source_label":label,"measured":null}
        });
        match check {
            "gold-lines" => {
                let kind = if !r["cwe"].is_null() || source.starts_with("juliet") {
                    "security"
                } else if matches!(string(r, "kind"), "bounds" | "error_handling") {
                    string(r, "kind")
                } else {
                    "logic"
                };
                let Some((diff, defects, _)) = reverse(string(r, "patch"), kind) else {
                    continue;
                };
                t["kind_source"] = json!(if kind == "security" {
                    "CWE"
                } else if kind == "logic" {
                    "default"
                } else {
                    "category"
                });
                t["diff"] = json!(diff);
                t["defects"] = defects;
            }
            "computed" if source == "pages" => {
                let (kind, line, rule) = RULES[draw % 8];
                let base = string(r, "page").trim_end();
                if base.is_empty() {
                    continue;
                }
                t["page"] = json!(format!("{base}\n{line}"));
                t["file"] = r["file"].clone();
                t["checklist"] = json!([format!("{kind}: {rule}")]);
                t["defects"] =
                    json!([{"file":r["file"],"line":base.lines().count()+1,"kind":kind}]);
                t["seed"] = json!(seed);
            }
            "computed" => {
                if !r["required"].is_array() {
                    continue;
                }
                t["required"] = r["required"].clone()
            }
            "gold-set" => {
                let Some((_, _, functions)) = reverse(string(r, "patch"), "") else {
                    continue;
                };
                let mut gold = BTreeSet::new();
                for file in string(r, "patch")
                    .lines()
                    .filter_map(|l| l.strip_prefix("+++ b/"))
                {
                    gold.insert(format!("file:{file}"));
                }
                for (prefix, values) in [("function", &functions), ("test", &r["FAIL_TO_PASS"])] {
                    for v in values
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                    {
                        gold.insert(format!("{prefix}:{v}"));
                    }
                }
                if gold.is_empty() {
                    continue;
                }
                t["gold"] = json!(gold);
                t["context"] = r["context"].clone();
                t["repo"] = r["repo"].clone();
                t["base_commit"] = r["base_commit"].clone();
            }
            "similarity" | "exact" => {
                if r["gold"].is_null() {
                    continue;
                }
                t["gold"] = r["gold"].clone();
                t["context"] = r["context"].clone();
                t["diff"] = r["diff"].clone()
            }
            "tests" => {
                if source.starts_with("juliet") && r["behavioural"] != true {
                    continue;
                }
                if source == "devbench"
                    && !matches!(string(r, "stage"), "implementation" | "unit-test")
                {
                    continue;
                }
                for k in [
                    "correct",
                    "defect",
                    "snapshot",
                    "answer",
                    "checks",
                    "repo",
                    "base_commit",
                    "patch",
                    "FAIL_TO_PASS",
                    "PASS_TO_PASS",
                ] {
                    t[k] = r[k].clone()
                }
                if source == "mutants" {
                    let code = string(r, "correct");
                    let ops = [("<=", "<"), (">=", ">"), ("==", "!="), (" + ", " - ")];
                    let possible: Vec<_> = ops.iter().filter(|(a, _)| code.contains(a)).collect();
                    if possible.is_empty() {
                        continue;
                    }
                    let (a, b) = possible[draw % possible.len()];
                    t["defect"] = json!(code.replacen(a, b, 1));
                    t["seed"] = json!(seed);
                }
                if r["language"] != "rust"
                    || (r["repo"].is_string()
                        && !r["correct"].is_string()
                        && !r["snapshot"].is_string())
                {
                    if !r["command"].as_array().is_some_and(|a| !a.is_empty()) {
                        continue;
                    }
                    check = "external-tests";
                    t["command"] = r["command"].clone();
                } else if role == "tester"
                    && (!t["correct"].is_string()
                        || !t["defect"].is_string()
                        || t["correct"] == t["defect"]
                        || !t["answer"].is_string())
                    || role == "coder"
                        && (!t["snapshot"].is_string()
                            || !t["checks"]
                                .as_array()
                                .is_some_and(|a| !a.is_empty() && a.iter().all(Value::is_string))
                            || !t["answer"].is_string())
                {
                    continue;
                }
            }
            _ => continue,
        }
        t["answer_check"] = match check {
            "similarity" => json!({"kind":check,"threshold":0.8,"reduced":true}),
            "external-tests" => json!({"kind":check,"command":t["command"]}),
            _ => json!({"kind":check}),
        };
        for variant in 0..if check == "gold-lines" { 2 } else { 1 } {
            if variant == 1 {
                t["diff"] = r["patch"].clone();
                t["defects"] = json!([])
            }
            let upstream = format!("{raw}/{role}/{variant}");
            t["upstream_id"] = json!(upstream);
            t["id"] = json!(sha256(
                json!([source, upstream, s["version"]])
                    .to_string()
                    .as_bytes()
            ));
            result.push(t.clone())
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_cache_import() -> io::Result<()> {
        let cache = crate::bounded::scratch("public-book");
        let mut registry: Value =
            serde_json::from_str(include_str!("../../bench/book/sources.json"))?;
        let plan: Value = serde_json::from_str(include_str!("../../bench/book/plan.json"))?;
        let out = cache.join("out");
        let inputs = [
            (
                "natural-plan",
                "trip_planning.json",
                json!({"one":{
                    "num_cities":"3","cities":"Elm**Bay**Oak","durations":"2**3**2",
                    "prompt_0shot":"You plan to visit 3 European cities for 5 days in total. Here are the cities that have direct flights:\nElm and Bay, Bay and Oak.",
                    "golden_plan":"Day 1-2: Elm. Day 2-4: Bay. Day 4-5: Oak.",
                    "prompt_5shot":"private examples","pred_5shot_pro":"private prediction"
                }}),
            ),
            (
                "natural-plan",
                "meeting_planning.json",
                json!({"one":{
                    "num_people":1,"constraints":[["Pier","9:00AM"],["Pat","Hill","9:00AM to 11:00AM",30]],
                    "dist_matrix":{"Pier":{"Hill":15},"Hill":{"Pier":20}},
                    "prompt_0shot":"Plan my day.","golden_plan":["You meet Pat for 30 minutes from 9:30AM to 10:00AM."]
                }}),
            ),
            (
                "natural-plan",
                "calendar_scheduling.json",
                json!({"one":{
                    "num_people":"2","num_days":"1","duration":"0.5",
                    "prompt_0shot":"TASK: Meet for half an hour between the work hours of 9:00 to 17:00 on Monday.\nPat is busy on Monday during 9:00 to 10:00;\nLee is free the entire day.",
                    "golden_plan":"Monday, 10:00 - 10:30"
                }}),
            ),
            (
                "accessibility-fix",
                "tasks.jsonl",
                json!({"id":"p","kind":"single",
                "prompt":"Fix <img src='town'>","expected":"<img src='town' alt='Town'>",
                "metadata":{"defects":["missing-alt"]}}),
            ),
        ];
        for (id, file, value) in inputs {
            let source = registry["sources"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|s| s["id"] == id)
                .expect("registered public source");
            let mut bytes = value.to_string();
            if file == "tasks.jsonl" {
                bytes.push('\n');
                bytes.push_str(&json!({"id":"q","kind":"single","prompt":"Fix <p>x</p>","expected":"<p>x</p>","metadata":{"defects":["missing-alt","low-contrast"]}}).to_string());
            }
            assert_eq!(string(&source["files"], file).len(), 64);
            source["files"][file] = json!(sha256(bytes.as_bytes()));
            fs::create_dir_all(cache.join(id))?;
            fs::write(cache.join(id).join(file), bytes)?;
        }
        let m = import(&cache, &out, &registry, &plan)?;
        assert_eq!(m["sources"]["natural-plan"]["kept"], 3);
        assert!(m["sources"]["natural-plan"]["attribution"].is_string());
        assert_eq!(m["sources"]["accessibility-fix"]["kept"], 1);
        assert_eq!(
            m["sources"]["accessibility-fix"]["dropped"]["unsupported fault: low-contrast"],
            1
        );
        assert_eq!(m["origin"]["public"], 4);
        assert_eq!(m["origin"]["own"], 0);
        assert_eq!(m["sources"]["natural-plan"]["spdx"], "CC-BY-4.0");
        assert!(
            m["sources"]["natural-plan"]["attribution"]
                .as_str()
                .unwrap()
                .contains("Apache-2.0")
        );
        for name in m["suites"].as_array().unwrap() {
            let suite = read(&out.join(format!("{}.json", name.as_str().unwrap())))?;
            assert_eq!(runner::verify(&suite)?["ok"], true);
            for t in suite["tasks"].as_array().unwrap() {
                assert_eq!(t["split"], "public");
                let mut attempt = t.clone();
                runner::json_task(&mut attempt)?;
                assert!(attempt.get("gold").is_none());
                let brief = crate::bench::brief(&attempt, "solution.mjs").unwrap();
                assert!(brief.starts_with(string(t, "task")));
                assert!(!brief.contains("private"));
                assert!(!brief.contains("Day 1-2: Elm"));
                assert!(!brief.contains("alt='Town'"));
                assert!(!brief.contains("You meet Pat"));
                assert!(!brief.contains("Monday, 10:00"));
                assert!(brief.contains(if t["source"] == "natural-plan" {
                    plans::format(t)
                } else {
                    "complete fixed HTML"
                }));
                assert_eq!(checks::grade(&attempt, &t["gold"])?["pass"], true);
                if t["source"] == "natural-plan" {
                    assert_eq!(t["role"], "orchestrator");
                    assert_eq!(t["age"], "public-by-2026-12-21");
                }
                assert!(t["age"].is_string());
                assert!(!t.to_string().contains("private"));
                assert!(!t.to_string().contains("golden_plan"));
            }
        }
        fs::write(cache.join("natural-plan/trip_planning.json"), "{}")?;
        assert!(
            import(&cache, &out, &registry, &plan)
                .unwrap_err()
                .to_string()
                .contains("sha256 mismatch")
        );
        Ok(())
    }

    #[test]
    fn scope_uses_patch_paths_before_fallback_and_flags() {
        let (name, parts) = scope(&json!({
            "patch":"--- a/alpha/one.rs\n+++ b/alpha/one.rs\n--- a/beta/two.rs\n+++ b/beta/two.rs\n",
            "files":["ignored/file"], "network":true, "report":true
        }));
        assert_eq!(parts, [1, 1, 2, 0, 1]);
        assert_eq!(name, "S3");

        assert_eq!(
            scope(&json!({"files":["x","y","z","q"],"open":true})),
            ("S3".into(), [2, 0, 0, 2, 0])
        );
        assert_eq!(
            scope(&json!({"file":"one.rs","new_package":true})),
            ("S2".into(), [3, 0, 0, 0, 0])
        );
        assert_eq!(scope(&json!({})), ("S2".into(), [2, 0, 0, 1, 0]));
    }

    #[test]
    fn reverse_reverses_hunks_and_tracks_deleted_lines() {
        let patch = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -4,2 +4,3 @@ fn sample()\n keep\n-old\n+new\n+extra\n";
        let (diff, defects, functions) = reverse(patch, "logic").unwrap();
        assert_eq!(
            diff,
            "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -4,3 +4,2 @@ fn sample()\n keep\n+old\n-new\n-extra\n"
        );
        assert_eq!(
            defects,
            json!([{"file":"src/lib.rs","line":5,"kind":"logic"}])
        );
        assert_eq!(functions, json!(["fn sample()"]));
        assert!(reverse("not a diff", "logic").is_none());
        assert!(reverse("--- a/file\n", "logic").is_none());
    }

    #[test]
    fn scrub_masks_case_markers_recursively_and_keeps_other_words() {
        let mut row = json!({"title":"BadCase CWE-79","nested":["nice testcase", 12]});
        scrub(&mut row, "badcase");
        assert_eq!(
            row["title"],
            format!(
                "unit_{:016x} unit_{:016x}-79",
                super::super::super::fnv1a(b"BadCase"),
                super::super::super::fnv1a(b"CWE")
            )
        );
        assert_eq!(row["nested"][1], 12);
        assert!(row["nested"][0].as_str().unwrap().contains("nice"));
    }

    #[test]
    fn expand_computed_and_gold_line_rows_and_skips_invalid_rows() {
        let source = json!({"id":"custom","version":"v2","roles":["coder","tester","unknown"],"types":["fix","feature"],"answer_check":{"coder":"computed","tester":"tests"},"date_field":"date"});
        let input = json!({"id":"r-17","type":"fix","language":"rust","task":"Repair varied behavior","required":["edge","empty"],"correct":"x + 1","defect":"x - 1","answer":"observed result","date":"2026-02-03","files":["src/a.rs"]});
        let out = expand(&source, &input, 93);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["required"], json!(["edge", "empty"]));
        assert_eq!(out[0]["type"], "fix");
        let tester_source =
            json!({"id":"custom","roles":["tester"],"answer_check":{"tester":"tests"}});
        assert_eq!(expand(&tester_source, &input, 93)[0]["type"], "tests");
        assert!(expand(&source, &json!({"id":"empty"}), 2).is_empty());

        let gold_source = json!({"id":"swe-verified","version":"1","roles":["coder"],"types":["fix"],"answer_check":{"coder":"gold-lines"}});
        let gold_input = json!({"id":"case-7","patch":"--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@ f()\n-old\n+new\n","language":"rust"});
        let gold = expand(&gold_source, &gold_input, 1);
        assert_eq!(gold.len(), 2);
        assert_eq!(gold[0]["defects"][0]["kind"], "logic");
        assert_eq!(
            gold[0]["diff"],
            "--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@ f()\n+old\n-new\n"
        );
        assert_eq!(gold[1]["defects"], json!([]));
    }
}
