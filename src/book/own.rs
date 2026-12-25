// SPDX-License-Identifier: BSD-3-Clause
//! Private, locally authored tasks. Only the documented role fields survive
//! conversion. In particular a row cannot supply its own grading method.
use super::*;
use crate::bench;
use crate::scratch::Scratch;
use std::process::Command;

#[cfg(test)]
mod tests;

type Check<T> = Result<T, String>;

fn label(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 128 && !s.chars().any(char::is_control)
}

fn task_id(id: &str) -> bool {
    label(id)
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}

fn field<'a>(row: &'a Value, key: &str) -> Check<&'a str> {
    row[key]
        .as_str()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| format!("missing {key}"))
}

fn candidate(row: &Value) -> Check<Value> {
    let domain = field(row, "domain")?;
    if !safe(domain) || domain.len() > 64 || domain.starts_with('-') || domain.ends_with('-') {
        return Err("invalid domain".into());
    }
    if !task_id(field(row, "id")?) {
        return Err("invalid id".into());
    }
    let scope = match field(row, "size")? {
        "large" => "S3",
        "xl" => "S4",
        _ => return Err("size must be large or xl".into()),
    };
    let author = &row["author"];
    let date_text = string(author, "date");
    if author.as_object().is_none_or(|fields| {
        fields
            .keys()
            .any(|k| !matches!(k.as_str(), "agent" | "model" | "date" | "provider"))
    }) || !label(string(author, "agent"))
        || !label(string(author, "model"))
        || date_text.len() != 10
        || date(date_text).is_err()
        || author
            .get("provider")
            .is_some_and(|p| !p.as_str().is_some_and(label))
    {
        return Err("invalid author (agent, model, date)".into());
    }
    for key in ["network", "clock", "random", "display"] {
        if row[key] == true {
            return Err(format!("requires {key}"));
        }
    }
    let why = field(row, "why_hard")?.trim();
    if why.contains(['\n', '\r']) || [". ", "! ", "? "].iter().any(|p| why.contains(p)) {
        return Err("why_hard must be one sentence".into());
    }
    let role = match row["role"]
        .as_str()
        .or(row["kind"].as_str())
        .unwrap_or("coder")
    {
        "docs" | "ui-docs" => "ui-docs",
        r @ ("reviewer" | "tester" | "coder") => r,
        _ => return Err("invalid role".into()),
    };
    let (kind, skill, language, fields): (_, _, _, &[&str]) = match role {
        "coder" => (
            "tests",
            "fix",
            "rust",
            &[
                "snapshot",
                "files",
                "answer",
                "answer_files",
                "example",
                "checks",
                "symbol",
            ],
        ),
        "tester" => ("tests", "test", "rust", &["correct", "defect", "answer"]),
        "reviewer" => ("gold-lines", "review", "rust", &["diff", "defects"]),
        _ => (
            "gold-lines",
            "review",
            "markdown",
            &["file", "page", "checklist", "defects"],
        ),
    };
    let mut t = json!({"id":row["id"],"task":field(row,"task")?,"domain":domain,
        "role":role,"language":row["language"].as_str().unwrap_or(language),
        "skill":row["skill"].as_str().unwrap_or(skill),"type":row["skill"].as_str().unwrap_or(skill),
        "size":row["size"],"scope":scope,"source":"own","origin":"own","split":"fresh",
        "item_date":date_text,"why_hard":why,"author":author,"wrong":row["wrong"],
        "answer_check":{"kind":kind}});
    for &k in fields {
        if let Some(v) = row.get(k) {
            t[k] = v.clone()
        }
    }
    let wrong = t["wrong"]
        .as_array()
        .filter(|a| (3..=64).contains(&a.len()))
        .ok_or("need 3 to 64 distinct wrong answers")?;
    let mut seen = BTreeSet::new();
    for w in wrong {
        let key = if let Some(s) = w.as_str() {
            compact(s)
        } else if let Some(rows) = w.as_array() {
            let mut rows = rows.iter().map(Value::to_string).collect::<Vec<_>>();
            rows.sort();
            rows.join("\n")
        } else {
            compact(&w.to_string())
        };
        if !seen.insert(key) {
            return Err("duplicate wrong answer".into());
        }
    }
    if bench::reviewer::supports(role) {
        validate_findings(&t, wrong)?;
    } else {
        validate_code(&t, wrong)?;
    }
    Ok(t)
}

fn compact(s: &str) -> String {
    s.split_whitespace().collect()
}

fn validate_findings(t: &Value, wrong: &[Value]) -> Check<()> {
    let docs = t["role"] == "ui-docs";
    if docs {
        if !pin_name(field(t, "file")?) {
            return Err("invalid page name".into());
        }
        field(t, "page")?;
        if !t["checklist"].as_array().is_some_and(|a| {
            !a.is_empty()
                && a.iter().all(|v| {
                    v.as_str()
                        .and_then(|s| s.split_once(':'))
                        .is_some_and(|(k, msg)| label(k) && !msg.trim().is_empty())
                })
        }) {
            return Err("invalid checklist".into());
        }
    } else {
        field(t, "diff")?;
    }
    for findings in std::iter::once(&t["defects"]).chain(wrong) {
        let rows = findings.as_array().ok_or("expected array of findings")?;
        for f in rows {
            if f.as_object().is_none_or(|o| o.len() != 3)
                || !pin_name(string(f, "file"))
                || !label(string(f, "kind"))
                || !f["line"]
                    .as_u64()
                    .is_some_and(|n| (1..=u32::MAX as u64).contains(&n))
            {
                return Err("invalid finding".into());
            }
        }
    }
    for f in t["defects"].as_array().unwrap() {
        if docs
            && (t["file"] != f["file"]
                || f["line"].as_u64().unwrap() > string(t, "page").lines().count() as u64
                || !t["checklist"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v.as_str().unwrap().split_once(':').unwrap().0 == f["kind"]))
        {
            return Err("defect outside page or checklist".into());
        }
    }
    let prompt = bench::reviewer::prompt(string(t, "role"), t).map_err(|e| e.to_string())?;
    let public = compact(&prompt);
    if public.contains(&compact(string(t, "why_hard")))
        || t["defects"].as_array().unwrap().iter().any(|f| {
            public.contains(&compact(&f.to_string()))
                || public.contains(&compact(&crate::canonical::text(f)))
        })
    {
        return Err("hidden finding exposed".into());
    }
    Ok(())
}

// Reject common external inputs before invoking any native grader. This
// screen cannot make arbitrary programs safe to execute.
fn offline(code: &str, language: &str, modules: &[&str]) -> Check<()> {
    if language == "python"
        && let Some(reason) = classes::blocked(code, modules)
    {
        return Err(reason.into());
    }
    let flat = compact(code).to_ascii_lowercase();
    for (reason, patterns) in [
        (
            "network",
            "http:// https:// std::net tcpstream tcplistener udpsocket socket( fetch( node:http node:net websocket net/http curl wget /dev/tcp",
        ),
        (
            "clock",
            "systemtime instant:: ::now( .now( .today( .utcnow( sleep( date.now newdate( performance.now $seconds $(date <time.h> clock_gettime",
        ),
        (
            "random input",
            "random rand:: rand( urandom stdin readline( getentropy scanf(",
        ),
        (
            "display",
            "tkinter pyplot matplotlib window. document. display( $display winit egui gtk:: x11/ showwindow",
        ),
        (
            "external access",
            "std::process command::new include_str! include_bytes! std::fs os.system os.popen __import__ subprocess eval( exec( child_process popen( system( env!( os.environ os.getenv",
        ),
    ] {
        if patterns.split_ascii_whitespace().any(|p| flat.contains(p)) {
            return Err(reason.into());
        }
    }
    if language == "rust" && bench::rust_answer::strip(code).is_none()
        || language != "rust" && bench::test_specific(code)
    {
        return Err("unsupported or test-specific code".into());
    }
    Ok(())
}

fn validate_code(t: &Value, wrong: &[Value]) -> Check<()> {
    let lang = string(t, "language");
    let tester = t["role"] == "tester";
    if bench::solution(t).is_err() || tester && lang != "rust" {
        return Err("invalid language for role".into());
    }
    let mut visible = vec![string(t, "task")];
    let mut code = vec![];
    let mut hidden = vec![string(t, "why_hard")];
    if t["answer"] != t["snapshot"] {
        hidden.push(field(t, "answer")?);
    }
    let mut modules = vec!["solution"];
    if tester {
        visible.push(field(t, "correct")?);
        hidden.push(field(t, "defect")?);
        code.extend([string(t, "correct"), string(t, "defect")]);
        if wrong
            .iter()
            .any(|w| !w.as_str().is_some_and(|s| compact(s).contains("#[test]")))
        {
            return Err("wrong tests must contain a Rust test".into());
        }
    } else {
        if lang == "python" && bench::python_import(t).is_err() {
            return Err("invalid Python symbol".into());
        }
        let snapshot = t["snapshot"].as_str().ok_or("missing snapshot")?;
        visible.push(snapshot);
        code.push(snapshot);
        let mut names = BTreeSet::new();
        if let Some(files) = t.get("files") {
            for (n, v) in files.as_object().ok_or("invalid files")? {
                let lower = n.to_ascii_lowercase();
                let stem = lower.split('.').next().unwrap_or("");
                if !bench::is_plain_name(t, n)
                    || n.len() > 128
                    || stem.is_empty()
                    || matches!(
                        stem,
                        "solution" | "test_solution" | "main" | "nul" | "aux" | "con" | "prn"
                    )
                    || stem.starts_with("com") && stem[3..].parse::<u8>().is_ok()
                    || stem.starts_with("lpt") && stem[3..].parse::<u8>().is_ok()
                    || !names.insert(lower)
                {
                    return Err("unsafe or conflicting file name".into());
                }
                modules.push(n.split('.').next().unwrap());
                let text = v.as_str().ok_or("invalid file")?;
                visible.push(text);
                code.push(text);
            }
        }
        if t.get("example").is_some() {
            let ex = field(t, "example")?;
            if bench::example_test(t).is_none() {
                return Err("unsupported example".into());
            }
            visible.push(ex);
            code.push(ex);
        }
        let checks = t["checks"]
            .as_array()
            .ok_or("missing checks")?
            .iter()
            .map(|c| c.as_str().ok_or("invalid check"))
            .collect::<Result<Vec<_>, _>>()?;
        if checks.iter().all(|s| s.trim().is_empty()) {
            return Err("empty checks".into());
        }
        let joined = checks.join("\n");
        offline(&joined, lang, &modules)?;
        hidden.extend(checks.into_iter().filter(|s| compact(s).len() >= 8));
        if visible
            .iter()
            .any(|text| compact(text).contains(&compact(&joined)))
        {
            return Err("hidden checks exposed".into());
        }
    }
    for (i, a) in std::iter::once(t).chain(wrong).enumerate() {
        if a.is_string() {
            let src = a.as_str().unwrap();
            if src.trim().is_empty() {
                return Err("empty wrong answer".into());
            }
            code.push(src);
            continue;
        }
        code.push(field(a, "answer")?);
        if let Some(files) = a.get("answer_files") {
            for (n, v) in files.as_object().ok_or("invalid answer_files")? {
                if t["files"].get(n).is_none() {
                    return Err("answer_files outside snapshot".into());
                }
                let text = v.as_str().ok_or("invalid answer file")?;
                if i == 0 && v != &t["files"][n] && !text.trim().is_empty() {
                    hidden.push(text)
                }
                code.push(text);
            }
        }
    }
    for text in code {
        offline(text, lang, &modules)?;
    }
    let public = visible.iter().map(|s| compact(s)).collect::<Vec<_>>();
    if hidden
        .iter()
        .map(|s| compact(s))
        .any(|secret| public.iter().any(|v| v.contains(&secret)))
    {
        return Err("hidden checks or answer exposed".into());
    }
    Ok(())
}

fn current(t: &Value, a: &Value) -> Value {
    let mut files = t["files"].as_object().cloned().unwrap_or_default();
    if let Some(changes) = a["answer_files"].as_object() {
        files.extend(changes.clone());
    }
    Value::Object(files)
}

fn prove(t: &Value, mut run: impl FnMut(&mut Command, &Path) -> io::Result<bool>) -> Check<()> {
    let findings = bench::reviewer::supports(string(t, "role"));
    let snapshot = if t["role"] == "tester" {
        json!(bench::tester::START)
    } else {
        t["snapshot"].clone()
    };
    let reference = if findings { &t["defects"] } else { t };
    let mut judge = |submission: Option<&Value>, example: bool| -> io::Result<bool> {
        let a = submission.unwrap_or(&snapshot);
        if findings {
            let score = bench::reviewer::grade(t, &a.to_string())?;
            return Ok(bench::reviewer::passes(&score));
        }
        let logs = Scratch::new("book")?;
        let mut task = t.clone();
        task["current_files"] = current(t, a);
        let code = a.as_str().unwrap_or_else(|| string(a, "answer"));
        // A typo that stops compilation is no evidence of a useful
        // negative control. A starter snapshot may still be a stub.
        let pass = bench::grade(&logs, &task, code, |cmd, dir| {
            let ok = run(cmd, dir)?;
            if !ok
                && submission.is_some()
                && matches!(cmd.get_program().to_str(), Some("rustc" | "go" | "cc"))
            {
                return Err(io::Error::other("compilation failed"));
            }
            Ok(ok)
        })?;
        Ok(pass && (!example || bench::visible_test(&logs, &task, code, &mut run)?))
    };
    for i in 1..=3 {
        if !judge(Some(reference), true).map_err(|e| format!("reference grader: {e}"))? {
            return Err(format!("reference failed on run {i}"));
        }
    }
    if judge(None, false).map_err(|e| format!("snapshot grader: {e}"))? {
        return Err("unchanged snapshot passed".into());
    }
    for (i, w) in t["wrong"].as_array().unwrap().iter().enumerate() {
        if judge(Some(w), false).map_err(|e| format!("wrong answer {} grader: {e}", i + 1))? {
            return Err(format!("wrong answer {} passed", i + 1));
        }
    }
    Ok(())
}

// Revert the entire edit, including modules. Keeping even one submitted
// module can make a legitimate multi-file repair appear to pass unchanged.
pub(super) fn grade(
    logs: &Path,
    t: &Value,
    code: &str,
    mut run: impl FnMut(&mut Command, &Path) -> io::Result<bool>,
) -> io::Result<bool> {
    if !bench::grade(logs, t, code, &mut run)? {
        return Ok(false);
    }
    if t["role"] == "tester" {
        return Ok(true);
    }
    if !bench::visible_test(logs, t, code, &mut run)? {
        return Err(io::Error::other(bench::TEST_CMD_VOID));
    }
    let mut before = t.clone();
    before["current_files"] = t["files"].clone();
    let undo = logs.join("undo");
    fs::create_dir(&undo)?;
    Ok(!bench::grade(&undo, &before, string(t, "snapshot"), run)?)
}

pub(super) fn verify(s: &Value) -> io::Result<Value> {
    let mut rows = vec![];
    for t in s["tasks"].as_array().ok_or_else(invalid)? {
        let reason = prove(t, bench::success).err();
        rows.push(json!({"task":t["id"],"role":t["role"],"author":t["author"],"pass":reason.is_none(),"reason":reason}));
    }
    Ok(json!({"suite":s["suite"],"ok":rows.iter().all(|v|v["pass"]==true),"tasks":rows}))
}

fn domain_suite(domain: &str, tasks: Vec<Value>) -> Value {
    let role = string(&tasks[0], "role");
    let role = if tasks.iter().all(|t| t["role"] == role) {
        role
    } else {
        "mixed"
    };
    let template = match role {
        "reviewer" => "reviewer-v1",
        "ui-docs" => "docs-v1",
        "tester" => "tester-v1",
        _ => bench::DEFAULT_TEMPLATE,
    };
    json!({"suite":format!("own-{domain}"),"role":role,"version":1,"template":template,"tasks":tasks})
}

// Bench batches measure one role. A domain can contain several of them.
pub(super) fn batches(s: Value) -> io::Result<Vec<Value>> {
    if s["role"] != "mixed" {
        return Ok(vec![s]);
    }
    let mut roles = BTreeMap::<String, Vec<Value>>::new();
    for t in s["tasks"].as_array().ok_or_else(invalid)? {
        roles
            .entry(string(t, "role").into())
            .or_default()
            .push(t.clone());
    }
    Ok(roles
        .into_values()
        .map(|tasks| {
            let domain = string(&tasks[0], "domain").to_owned();
            domain_suite(&domain, tasks)
        })
        .collect())
}

pub(super) fn load(dir: &Path, name: &str) -> io::Result<Value> {
    let domain = name
        .strip_prefix("own-")
        .filter(|d| safe(d))
        .ok_or_else(invalid)?;
    let s = read(&dir.join(format!("{name}.json")))?;
    let mut tasks = vec![];
    let mut ids = BTreeSet::new();
    for row in s["tasks"].as_array().ok_or_else(invalid)? {
        if row["domain"] != domain || !ids.insert(string(row, "id").to_ascii_lowercase()) {
            return Err(invalid());
        }
        tasks.push(candidate(row).map_err(io::Error::other)?);
    }
    if tasks.is_empty() || s != domain_suite(domain, tasks) {
        return Err(invalid());
    }
    Ok(s)
}

#[derive(Default)]
struct Index {
    ids: BTreeSet<String>,
    texts: Vec<BTreeSet<String>>,
}

fn tokens(t: &Value) -> BTreeSet<String> {
    ["task", "snapshot", "correct", "diff", "page", "context"]
        .into_iter()
        .map(|k| string(t, k))
        .chain(
            t["files"]
                .as_object()
                .into_iter()
                .flat_map(|o| o.values().filter_map(Value::as_str)),
        )
        .flat_map(|s| s.split(|c: char| !c.is_alphanumeric()))
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect()
}

impl Index {
    fn insert(&mut self, t: &Value) {
        self.ids.insert(string(t, "id").to_ascii_lowercase());
        self.texts.push(tokens(t));
    }
    fn duplicate(&self, t: &Value) -> bool {
        let words = tokens(t);
        self.ids.contains(&string(t, "id").to_ascii_lowercase())
            || self.texts.iter().any(|prior| {
                let total = words.len() + prior.len();
                20 * words.len().min(prior.len()) >= 9 * total
                    && 20 * words.intersection(prior).count() >= 9 * total
            })
    }
}

fn register(m: &mut Value, name: &str, t: &Value) -> io::Result<()> {
    let suites = m["suites"].as_array_mut().ok_or_else(invalid)?;
    if !suites.iter().any(|n| n == name) {
        suites.push(json!(name))
    }
    bump(&mut m["origin"]["own"]);
    let id = string(t, "id");
    if !m["items"][id].is_null() {
        return Err(io::Error::other("duplicate book id"));
    }
    m["items"][id] = json!({"source":"own","origin":"own","domain":t["domain"],"role":t["role"],
        "size":t["size"],"author":t["author"],"item_date":t["item_date"],"split":t["split"],"answer_check":t["answer_check"]["kind"]});
    Ok(())
}

pub(super) fn preserve(out: &Path, m: &mut Value, name: &str) -> io::Result<()> {
    for t in load(out, name)?["tasks"].as_array().ok_or_else(invalid)? {
        register(m, name, t)?;
    }
    Ok(())
}

pub(super) fn add(input: &Path, out: &Path) -> io::Result<Value> {
    let text = crate::bounded::read_text(input, crate::bounded::STATE_MAX)?;
    let path = out.join("MANIFEST.json");
    let mut manifest = if path.try_exists()? {
        read(&path)?
    } else {
        json!({"suites":[],"items":{},"origin":{"public":0,"own":0}})
    };
    let mut index = Index::default();
    let mut groups = BTreeMap::<String, Vec<Value>>::new();
    if !manifest["items"].is_object() || !manifest["origin"].is_object() {
        return Err(invalid());
    }
    for v in manifest["suites"].as_array().ok_or_else(invalid)? {
        let name = v.as_str().filter(|n| safe(n)).ok_or_else(invalid)?;
        let mut s = if name.starts_with("own-") {
            load(out, name)?
        } else {
            read(&out.join(format!("{name}.json")))?
        };
        let tasks = s["tasks"].as_array_mut().ok_or_else(invalid)?;
        for t in tasks.iter() {
            index.insert(t)
        }
        if let Some(domain) = name.strip_prefix("own-") {
            groups.insert(domain.into(), std::mem::take(tasks));
        }
    }
    let mut changed = BTreeSet::new();
    let mut dropped = vec![];
    let mut kept = 0;
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        if line.len() > 1_048_576 {
            dropped.push(json!({"line":i+1,"reason":"task exceeds 1 MiB"}));
            continue;
        }
        let row = serde_json::from_str::<Value>(line);
        let result = match &row {
            Ok(row) => candidate(row).and_then(|t| {
                let domain = string(&t, "domain");
                if groups
                    .keys()
                    .any(|d| d != domain && d.eq_ignore_ascii_case(domain))
                {
                    return Err("domain differs only by case".into());
                }
                if index.duplicate(&t) {
                    return Err("duplicate id or near duplicate task".into());
                }
                if !groups.contains_key(domain) && out.join(format!("own-{domain}.json")).exists() {
                    return Err("suite already exists outside manifest".into());
                }
                prove(&t, bench::success)?;
                Ok(t)
            }),
            Err(_) => Err("invalid JSON".into()),
        };
        match result {
            Ok(t) => {
                let domain = string(&t, "domain");
                register(&mut manifest, &format!("own-{domain}"), &t)?;
                changed.insert(domain.to_owned());
                index.insert(&t);
                groups.entry(domain.into()).or_default().push(t);
                kept += 1;
            }
            Err(reason) => {
                let id = row.as_ref().ok().and_then(|v| v["id"].as_str());
                dropped.push(json!({"line":i+1,"id":id,"reason":reason}));
            }
        }
    }
    if kept > 0 {
        // Check all sizes before replacing anything. Otherwise repeated
        // adds could leave a suite too large for the book reader.
        let mut updates = Vec::new();
        for d in &changed {
            let suite = domain_suite(d, groups.remove(d).unwrap());
            updates.push((
                out.join(format!("own-{d}.json")),
                crate::canonical::to_vec_pretty(&suite)?,
            ));
        }
        updates.push((path, crate::canonical::to_vec_pretty(&manifest)?));
        if updates
            .iter()
            .any(|(_, bytes)| bytes.len() as u64 > crate::bounded::STATE_MAX)
        {
            return Err(io::Error::other("book document exceeds 16 MiB"));
        }
        for (path, bytes) in updates {
            crate::files::replace(&path, &bytes)?;
        }
    }
    Ok(json!({"kept":kept,"dropped":dropped,"domains":changed}))
}
