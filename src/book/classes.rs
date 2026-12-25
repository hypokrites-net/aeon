// SPDX-License-Identifier: BSD-3-Clause
//! ClassEval JSON lists and Exercism Python practice trees become coder
//! items graded by each source's unittest suite. A documented converter
//! also emits the same rows as items.jsonl. Null pins stay refused.
use super::*;
use crate::bench::{grade, success};
use crate::scratch::Scratch;

const STDLIB: &[&str] = &["__future__", "abc", "argparse", "array", "ast", "base64", "binascii", "bisect", "builtins", "calendar", "cmath", "codecs", "collections", "configparser", "contextlib", "copy", "csv", "dataclasses", "datetime", "decimal", "difflib", "enum", "fnmatch", "fractions", "functools", "glob", "graphlib", "gzip", "hashlib", "heapq", "hmac", "html", "inspect", "io", "itertools", "json", "keyword", "locale", "logging", "math", "numbers", "operator", "os", "pathlib", "pprint", "queue", "re", "reprlib", "shlex", "shutil", "sqlite3", "statistics", "string", "struct", "sys", "tempfile", "textwrap", "traceback", "types", "typing", "unicodedata", "unittest", "warnings", "weakref", "xml", "zipfile", "zlib"];
const NETWORK: &[&str] = &[
    "aiohttp", "ftplib", "http", "httpx", "imaplib", "nntplib", "poplib",
    "requests", "select", "selectors", "smtplib", "socket", "ssl", "telnetlib",
    "urllib", "urllib3", "websocket", "webbrowser", "xmlrpc",
];
const DISPLAY: &[&str] = &[
    "curses", "idlelib", "matplotlib", "PIL", "pillow", "pygame", "pyplot",
    "tkinter", "turtle", "wx",
];

pub(super) fn class_source(id: &str) -> bool {
    matches!(id, "classeval" | "exercism")
}

pub(super) fn items(
    s: &Value,
    files: &BTreeMap<String, Vec<u8>>,
    report: &mut Value,
    mut collect: impl FnMut(Value) -> io::Result<()>,
) -> io::Result<()> {
    report["sizes"] = json!({"small": 0, "medium": 0, "large": 0});
    let spdx = string(s, "spdx");
    if spdx != "MIT" {
        return Err(invalid());
    }
    for t in rows(s, files)? {
        bump(&mut report["read"]);
        match candidate(s, &t) {
            Ok(mut item) => match prove(&item) {
                Ok(()) => {
                    item["upstream_licence"] = json!(spdx);
                    collect(item)?;
                }
                Err(reason) => bump(&mut report["dropped"][reason]),
            },
            Err(reason) => bump(&mut report["dropped"][reason]),
        }
    }
    Ok(())
}

/// Native ClassEval JSON, an Exercism practice tree, or converted items.jsonl.
fn rows(s: &Value, files: &BTreeMap<String, Vec<u8>>) -> io::Result<Vec<Value>> {
    let source = string(s, "id");
    if source == "classeval"
        && let Some(bytes) = files.get("ClassEval_data.json")
    {
        let list: Vec<Value> = serde_json::from_slice(bytes)?;
        return Ok(list);
    }
    if let Some(bytes) = files.get("items.jsonl") {
        return bytes
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_slice(l).map_err(io::Error::other))
            .collect();
    }
    if source == "exercism" {
        return Ok(exercism_rows(files));
    }
    Err(invalid())
}

/// Convert `exercises/practice/NAME` files into ClassEval-shaped rows.
fn exercism_rows(files: &BTreeMap<String, Vec<u8>>) -> Vec<Value> {
    let mut groups: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (name, bytes) in files {
        let Some(rest) = name.strip_prefix("exercises/practice/") else {
            continue;
        };
        let Some((slug, file)) = rest.split_once('/') else {
            continue;
        };
        if let Ok(text) = std::str::from_utf8(bytes) {
            groups
                .entry(slug.to_owned())
                .or_default()
                .insert(file.to_owned(), text.to_owned());
        }
    }
    let mut out = Vec::new();
    for (slug, files) in groups {
        let module = slug.replace('-', "_");
        let instructions = files
            .get(".docs/instructions.md")
            .cloned()
            .unwrap_or_default();
        let blurb = files
            .get(".meta/config.json")
            .and_then(|t| serde_json::from_str::<Value>(t).ok())
            .map(|c| string(&c, "blurb").to_owned())
            .unwrap_or_default();
        let task = match (blurb.is_empty(), instructions.is_empty()) {
            (true, true) => String::new(),
            (false, true) => blurb,
            (true, false) => instructions,
            _ => format!("{blurb}\n\n{instructions}"),
        };
        let skeleton = files.get(&format!("{module}.py")).cloned().unwrap_or_default();
        let solution = files
            .get(".meta/example.py")
            .cloned()
            .unwrap_or_default();
        let test = files
            .get(&format!("{module}_test.py"))
            .cloned()
            .unwrap_or_default();
        out.push(json!({
            "task_id": slug,
            "skeleton": skeleton,
            "test": test,
            "solution_code": solution,
            "import_statement": format!("from {module} import *"),
            "class_name": module,
            "test_classes": [],
            "methods_info": method_names(&solution),
            "task": task,
            "language": "python"
        }));
    }
    out
}

fn method_names(code: &str) -> Value {
    let names: Vec<Value> = code
        .lines()
        .filter_map(|l| {
            l.trim()
                .strip_prefix("def ")
                .and_then(|r| r.split('(').next())
                .filter(|n| !n.starts_with('_') && *n != "if")
                .map(|n| json!({"method_name": n}))
        })
        .collect();
    json!(names)
}

fn candidate(s: &Value, row: &Value) -> Result<Value, String> {
    let source = string(s, "id");
    let raw_id = string(row, "task_id");
    if raw_id.is_empty() {
        return Err("missing id".into());
    }
    let skeleton = string(row, "skeleton");
    let answer = string(row, "solution_code");
    let test = string(row, "test");
    let class_name = string(row, "class_name");
    let imports = import_lines(row);
    let mut task = string(row, "task").to_owned();
    if task.is_empty() {
        task = brief_from(row);
    }
    if skeleton.trim().is_empty() {
        return Err("missing skeleton".into());
    }
    if answer.trim().is_empty() {
        return Err("missing reference".into());
    }
    if test.trim().is_empty() {
        return Err("missing tests".into());
    }
    if task.trim().is_empty() {
        return Err("missing instructions".into());
    }
    if skeleton == answer {
        return Err("empty skeleton passed".into());
    }
    let module = raw_id.replace('-', "_");
    let allowed = [class_name, raw_id, module.as_str(), "solution"];
    // Instructions are prose: a line of them may well begin with "from".
    for blob in [skeleton, answer, test, &imports] {
        if let Some(reason) = blocked(blob, &allowed) {
            return Err(reason.into());
        }
    }
    let symbol = symbols(&imports, &allowed, class_name);
    if symbol.is_empty() {
        return Err("missing id".into());
    }
    let checks = checks_from(&imports, test, &[class_name, &module]);
    let methods = row["methods_info"]
        .as_array()
        .map(|a| a.len())
        .unwrap_or_else(|| method_names(answer).as_array().map_or(0, |a| a.len()));
    let (scope, parts, size) = class_size(answer, methods, &task);
    let item_date = match string(row, "item_date") {
        d if !d.is_empty() => d.to_owned(),
        _ => string(s, "contaminated_before").to_owned(),
    };
    if item_date.len() < 10 {
        return Err("missing date".into());
    }
    let role = s["roles"][0].as_str().unwrap_or("coder");
    let ty = s["types"][0].as_str().unwrap_or("conform");
    let upstream = format!("{raw_id}/{role}/0");
    Ok(json!({
        "source": source,
        "source_version": s["version"],
        "role": role,
        "type": ty,
        "scope": scope,
        "scope_parts": parts,
        "language": "python",
        "task": task,
        "size": size,
        "skill": "code",
        "item_date": item_date,
        "difficulty": {"prior": scope, "source_label": size, "measured": null},
        "snapshot": skeleton,
        "answer": answer,
        "checks": [checks],
        "symbol": symbol,
        "answer_check": {"kind": "tests"},
        "upstream_id": upstream,
        "id": sha256(json!([source, upstream, s["version"]]).to_string().as_bytes())
    }))
}

fn brief_from(row: &Value) -> String {
    let class_name = string(row, "class_name");
    let mut lines = vec![format!("Implement the Python class {class_name}.")];
    if let Some(methods) = row["methods_info"].as_array() {
        for m in methods {
            let name = string(m, "method_name");
            if !name.is_empty() {
                let desc = [string(m, "description"), string(m, "method_description")]
                    .into_iter()
                    .find(|d| !d.is_empty())
                    .unwrap_or("");
                lines.push(if desc.is_empty() {
                    format!("- {name}")
                } else {
                    format!("- {name}: {desc}")
                });
            }
        }
    }
    lines.join("\n")
}

/// `import_statement` as text: ClassEval has a list of lines, a converted row may have a string.
fn import_lines(row: &Value) -> String {
    match &row["import_statement"] {
        Value::Array(lines) => lines
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n"),
        text => text.as_str().unwrap_or("").to_owned(),
    }
}

/// What the checks import from the solution. Other imports are not names of the solution.
fn symbols(imports: &str, modules: &[&str], class_name: &str) -> String {
    for line in imports.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("from ")
            && let Some((module, names)) = rest.split_once(" import ")
            && modules.contains(&module.trim())
        {
            let names = names.trim().trim_end_matches('\\').trim();
            if names == "*" {
                return "*".into();
            }
            let kept: Vec<_> = names
                .split(',')
                .map(|n| n.split_whitespace().next().unwrap_or(""))
                .filter(|n| ident(n))
                .collect();
            if !kept.is_empty() {
                return kept.join(", ");
            }
        }
    }
    if ident(class_name) {
        class_name.to_owned()
    } else {
        String::new()
    }
}

fn ident(n: &str) -> bool {
    let mut c = n.chars();
    matches!(c.next(), Some('A'..='Z' | 'a'..='z' | '_'))
        && c.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// The suite with its imports of the module turned to `solution`, after the imports that the
/// source keeps apart: its tests may use those names too.
fn checks_from(imports: &str, test: &str, modules: &[&str]) -> String {
    let modules: Vec<&str> = modules
        .iter()
        .copied()
        .filter(|m| !m.is_empty() && *m != "*")
        .collect();
    let mut lines = Vec::new();
    for line in imports.lines().chain(test.lines()) {
        let trim = line.trim();
        let indent = &line[..line.len() - line.trim_start().len()];
        if trim.starts_with("unittest.main(") {
            lines.push(format!("{indent}pass"));
            continue;
        }
        if let Some(rest) = trim.strip_prefix("from ")
            && let Some((module, names)) = rest.split_once(" import ")
            && modules.contains(&module)
        {
            lines.push(format!("{indent}from solution import {names}"));
            continue;
        }
        if let Some(rest) = trim.strip_prefix("import ") {
            let name = rest.split_whitespace().next().unwrap_or("");
            if modules.contains(&name) {
                lines.push(format!("{indent}import solution as {name}"));
                continue;
            }
        }
        lines.push(line.to_owned());
    }
    let body = lines.join("\n");
    format!(
        "import io, unittest\n{body}\n_result = unittest.TextTestRunner(stream=io.StringIO(), verbosity=0).run(unittest.defaultTestLoader.loadTestsFromModule(__import__('sys').modules['__main__']))\nassert _result.wasSuccessful() and _result.testsRun > 0"
    )
}

fn class_size(answer: &str, methods: usize, task: &str) -> (String, [usize; 5], &'static str) {
    let (scope, parts) = items::scope(&json!({
        "file": "solution.py",
        "suite": true,
        "task": task
    }));
    let lines = answer
        .lines()
        .filter(|l| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with('#')
        })
        .count();
    let from_answer = if methods <= 3 && lines <= 40 {
        1
    } else if methods <= 8 && lines <= 150 {
        2
    } else {
        3
    };
    let from_scope = scope
        .trim_start_matches('S')
        .parse::<usize>()
        .unwrap_or(1)
        .clamp(1, 3);
    let rank = from_answer.max(from_scope);
    let size = ["", "small", "medium", "large"][rank];
    (format!("S{rank}"), parts, size)
}

pub(super) fn blocked(code: &str, allowed: &[&str]) -> Option<&'static str> {
    // A call of input(), not of a name that ends in it.
    if code
        .match_indices("input(")
        .any(|(at, _)| !code[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '.'))
    {
        return Some("random input");
    }
    if code.contains(".now(")
        || code.contains(".today(")
        || code.contains(".utcnow(")
        || code.contains("time.time(")
        || code.contains("time.sleep(")
        || code.contains("time.monotonic(")
    {
        return Some("clock");
    }
    for line in code.lines().flat_map(|line| line.split(';')) {
        let tops = import_tops(line);
        for top in tops {
            if top == "." {
                return Some("third-party module");
            }
            if NETWORK.contains(&top) {
                return Some("network");
            }
            if DISPLAY.contains(&top) {
                return Some("display");
            }
            if top == "random" || top == "secrets" {
                return Some("random input");
            }
            if top == "time" {
                return Some("clock");
            }
            if allowed.contains(&top) {
                continue;
            }
            if !STDLIB.contains(&top) && ident(top) {
                return Some("third-party module");
            }
        }
    }
    None
}

/// The top modules an import statement names. A line of a docstring that begins with "from" or
/// "import" is no statement.
fn import_tops(line: &str) -> Vec<&str> {
    let line = line.split('#').next().unwrap_or("");
    let top = |name: &str| { name.find('.').unwrap_or(name.len()) };
    let mut words = line.split_whitespace();
    match words.next() {
        Some("import") => {
            let parts: Vec<Vec<&str>> = line.trim_start()["import".len()..]
                .split(',')
                .map(|part| part.split_whitespace().collect())
                .collect();
            let valid = parts
                .iter()
                .all(|part| matches!(part[..], [_] | [_, "as", _]));
            if valid {
                parts.iter().map(|part| &part[0][..top(part[0])]).collect()
            } else {
                Vec::new()
            }
        }
        Some("from") => match (words.next(), words.next()) {
            (Some(name), Some("import")) if name.starts_with('.') => vec!["."],
            (Some(name), Some("import")) => vec![&name[..top(name)]],
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

fn prove(task: &Value) -> Result<(), String> {
    let answer = string(task, "answer");
    let snapshot = string(task, "snapshot");
    for _ in 0..3 {
        let logs = Scratch::new("class-ref").map_err(|e| e.to_string())?;
        let ok = grade(&logs, task, answer, success).map_err(|e| e.to_string())?;
        if !ok {
            return Err("reference failed".into());
        }
    }
    let logs = Scratch::new("class-skel").map_err(|e| e.to_string())?;
    let ok = grade(&logs, task, snapshot, success).map_err(|e| e.to_string())?;
    if ok {
        return Err("empty skeleton passed".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(id: &str) -> Value {
        json!({
            "id": id,
            "version": "test-1",
            "spdx": "MIT",
            "roles": ["coder"],
            "types": ["conform"],
            "contaminated_before": "2026-06-30"
        })
    }

    fn class_row() -> Value {
        json!({
            "task_id": "Ledger",
            "class_name": "Ledger",
            "import_statement": "from Ledger import Ledger",
            "methods_info": [
                {"method_name": "add", "description": "add an amount"},
                {"method_name": "sub", "description": "subtract an amount"},
                {"method_name": "total", "description": "running total"},
                {"method_name": "reset", "description": "clear the total"}
            ],
            "skeleton": "class Ledger:\n    def __init__(self):\n        pass\n    def add(self, n):\n        pass\n    def sub(self, n):\n        pass\n    def total(self):\n        pass\n    def reset(self):\n        pass\n",
            "solution_code": "class Ledger:\n    def __init__(self):\n        self.n = 0\n    def add(self, n):\n        self.n += n\n        return self.n\n    def sub(self, n):\n        self.n -= n\n        return self.n\n    def total(self):\n        return self.n\n    def reset(self):\n        self.n = 0\n        return self.n\n",
            "test": "import unittest\nfrom Ledger import Ledger\nclass LedgerTest(unittest.TestCase):\n    def test_flow(self):\n        x = Ledger()\n        self.assertEqual(x.add(4), 4)\n        self.assertEqual(x.sub(1), 3)\n        self.assertEqual(x.total(), 3)\n        self.assertEqual(x.reset(), 0)\n        self.assertEqual(x.add(2), 2)\n"
        })
    }

    #[test]
    fn drops_network_clock_random_display_and_third_party() {
        for (code, reason) in [
            ("import numpy\n", "third-party module"),
            ("import socket\n", "network"),
            ("from urllib.request import urlopen\n", "network"),
            ("import time\n", "clock"),
            ("from datetime import datetime\ndatetime.now()\n", "clock"),
            ("import random\n", "random input"),
            ("x = input()\n", "random input"),
            ("import tkinter\n", "display"),
        ] {
            assert_eq!(blocked(code, &[]), Some(reason), "{code}");
        }
        assert_eq!(blocked("import math\nimport unittest\n", &[]), None);
        assert_eq!(blocked("from Ledger import Ledger\n", &["Ledger"]), None);
    }

    #[test]
    fn size_from_reference_methods_and_scope() {
        let row = class_row();
        let t = candidate(&source("classeval"), &row).unwrap();
        assert_eq!(t["size"], "medium");
        assert_eq!(t["scope"], "S2");
        assert!(t["origin"].is_null());
        assert_eq!(t["role"], "coder");
        assert_eq!(t["type"], "conform");
        assert_eq!(t["answer_check"]["kind"], "tests");
        assert!(t["id"].as_str().unwrap().chars().all(|c| c.is_ascii_hexdigit()));
        assert!(!t["task"].as_str().unwrap().contains("self.n += n"));
        let tiny = json!({
            "task_id": "Hi",
            "class_name": "Hi",
            "import_statement": "from Hi import hello",
            "methods_info": [{"method_name": "hello"}],
            "skeleton": "def hello():\n    pass\n",
            "solution_code": "def hello():\n    return 'hi'\n",
            "test": "import unittest\nfrom Hi import hello\nclass T(unittest.TestCase):\n    def test_hi(self):\n        self.assertEqual(hello(), 'hi')\n"
        });
        let t = candidate(&source("classeval"), &tiny).unwrap();
        assert_eq!(t["size"], "small");
        assert_eq!(t["scope"], "S1");
    }

    #[test]
    fn exercism_tree_to_rows() {
        let mut files = BTreeMap::new();
        files.insert(
            "exercises/practice/two-count/.docs/instructions.md".into(),
            b"Count with add, sub, total and reset.".to_vec(),
        );
        files.insert(
            "exercises/practice/two-count/.meta/config.json".into(),
            br#"{"blurb":"A small counter class"}"#.to_vec(),
        );
        files.insert(
            "exercises/practice/two-count/.meta/example.py".into(),
            b"def add(n, m):\n    return n + m\ndef sub(n, m):\n    return n - m\ndef total(n):\n    return n\ndef reset():\n    return 0\n".to_vec(),
        );
        files.insert(
            "exercises/practice/two-count/two_count.py".into(),
            b"def add(n, m):\n    pass\ndef sub(n, m):\n    pass\ndef total(n):\n    pass\ndef reset():\n    pass\n".to_vec(),
        );
        files.insert(
            "exercises/practice/two-count/two_count_test.py".into(),
            b"import unittest\nfrom two_count import add, sub, total, reset\nclass T(unittest.TestCase):\n    def test_all(self):\n        self.assertEqual(add(2, 3), 5)\n        self.assertEqual(sub(5, 1), 4)\n        self.assertEqual(total(4), 4)\n        self.assertEqual(reset(), 0)\n".to_vec(),
        );
        let rows = exercism_rows(&files);
        assert_eq!(rows.len(), 1);
        let t = candidate(&source("exercism"), &rows[0]).unwrap();
        assert_eq!(t["size"], "medium");
        assert_eq!(t["symbol"], "*");
        assert!(t["checks"][0].as_str().unwrap().contains("from solution import"));
    }

    #[test]
    fn converted_jsonl_matches_native_classeval() {
        let native = class_row();
        let line = format!("{native}\n");
        let mut files = BTreeMap::new();
        files.insert("items.jsonl".into(), line.into_bytes());
        let rows = rows(&source("classeval"), &files).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["task_id"], "Ledger");
    }

    #[test]
    fn class_import_keeps_public_medium_and_verify() -> io::Result<()> {
        let cache = crate::bounded::scratch("class-book");
        let mut registry: Value =
            serde_json::from_str(include_str!("../../bench/book/sources.json"))?;
        let plan: Value = serde_json::from_str(include_str!("../../bench/book/plan.json"))?;
        let out = cache.join("out");
        let licence = "MIT License\nSPDX-License-Identifier: MIT\n";
        let data = json!([class_row()]).to_string();
        let digest = sha256(data.as_bytes());
        let licence_digest = sha256(licence.as_bytes());
        {
            let source = registry["sources"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|s| s["id"] == "classeval")
                .expect("classeval");
            source["version"] = json!("test-1");
            source["licence_sha256"] = json!(licence_digest);
            source["files"] = json!({"ClassEval_data.json": digest});
        }
        fs::create_dir_all(cache.join("classeval"))?;
        fs::write(cache.join("classeval").join("LICENSE"), licence)?;
        fs::write(cache.join("classeval").join("ClassEval_data.json"), data)?;
        let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        files.insert(
            "exercises/practice/two-count/.docs/instructions.md".into(),
            b"Count with add, sub, total and reset.".to_vec(),
        );
        files.insert(
            "exercises/practice/two-count/.meta/config.json".into(),
            br#"{"blurb":"A small counter"}"#.to_vec(),
        );
        files.insert(
            "exercises/practice/two-count/.meta/example.py".into(),
            b"def add(n, m):\n    return n + m\ndef sub(n, m):\n    return n - m\ndef total(n):\n    return n\ndef reset():\n    return 0\n".to_vec(),
        );
        files.insert(
            "exercises/practice/two-count/two_count.py".into(),
            b"def add(n, m):\n    pass\ndef sub(n, m):\n    pass\ndef total(n):\n    pass\ndef reset():\n    pass\n".to_vec(),
        );
        files.insert(
            "exercises/practice/two-count/two_count_test.py".into(),
            b"import unittest\nfrom two_count import add, sub, total, reset\nclass T(unittest.TestCase):\n    def test_all(self):\n        self.assertEqual(add(2, 3), 5)\n        self.assertEqual(sub(5, 1), 4)\n        self.assertEqual(total(4), 4)\n        self.assertEqual(reset(), 0)\n".to_vec(),
        );
        let mut pins = serde_json::Map::new();
        fs::create_dir_all(cache.join("exercism/exercises/practice/two-count/.docs"))?;
        fs::create_dir_all(cache.join("exercism/exercises/practice/two-count/.meta"))?;
        for (name, bytes) in &files {
            pins.insert(name.clone(), json!(sha256(bytes)));
            fs::write(cache.join("exercism").join(name), bytes)?;
        }
        {
            let ex = registry["sources"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|s| s["id"] == "exercism")
                .expect("exercism");
            ex["version"] = json!("test-1");
            ex["licence_sha256"] = json!(licence_digest);
            ex["files"] = json!(pins);
        }
        fs::write(cache.join("exercism").join("LICENSE"), licence)?;
        write(
            &cache.join("FETCHED.json"),
            &json!([
                {"id":"classeval","version":"test-1"},
                {"id":"exercism","version":"test-1"}
            ]),
        )?;
        let m = import(&cache, &out, &registry, &plan)?;
        assert_eq!(m["sources"]["classeval"]["kept"], 1);
        assert_eq!(m["sources"]["classeval"]["sizes"]["medium"], 1);
        assert_eq!(m["sources"]["exercism"]["kept"], 1);
        assert_eq!(m["sources"]["exercism"]["sizes"]["medium"], 1);
        assert_eq!(m["origin"]["public"], 2);
        assert_eq!(m["origin"]["own"], 0);
        let mut found = false;
        for name in m["suites"].as_array().unwrap() {
            let suite = read(&out.join(format!("{}.json", name.as_str().unwrap())))?;
            if suite["role"] == "coder" {
                found = true;
                assert_eq!(runner::verify(&suite)?["ok"], true);
                for t in suite["tasks"].as_array().unwrap() {
                    assert_eq!(t["split"], "public");
                    assert_eq!(t["origin"], "public");
                    assert_eq!(t["upstream_licence"], "MIT");
                    assert_eq!(t["age"], "pre-cutoff");
                    assert!(t["source"] == "classeval" || t["source"] == "exercism");
                }
            }
        }
        assert!(found);
        {
            let source = registry["sources"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|s| s["id"] == "classeval")
                .expect("classeval");
            source["files"]["ClassEval_data.json"] = Value::Null;
        }
        // A pinned version does not stand for the digest of a file.
        let error = import(&cache, &out, &registry, &plan)
            .unwrap_err()
            .to_string();
        assert!(error.contains("unpinned"), "{error}");
        {
            let source = registry["sources"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|s| s["id"] == "classeval")
                .expect("classeval");
            source["licence_sha256"] = Value::Null;
            source["version"] = Value::Null;
        }
        assert!(
            import(&cache, &out, &registry, &plan)
                .unwrap_err()
                .to_string()
                .contains("unpinned")
        );
        Ok(())
    }

    #[test]
    fn prose_and_names_are_no_imports_or_calls() {
        for code in [
            "\"\"\"Take an item\n    from the list, or\n    import the rest.\"\"\"\n",
            "read_user_input(1)\nself.input(2)\n",
            "import os.path as p, sys  # noqa\n",
        ] {
            assert_eq!(blocked(code, &[]), None, "{code}");
        }
        assert_eq!(blocked("import os; import socket\n", &[]), Some("network"));
        assert_eq!(blocked("import json as j, numpy as np\n", &[]), Some("third-party module"));
        assert_eq!(blocked("from . import x\n", &[]), Some("third-party module"));
        let mut row = class_row();
        row["task"] = json!("Sums are taken\nfrom the ledger. Do not call input() or time.time().");
        assert!(candidate(&source("classeval"), &row).is_ok());
    }

    #[test]
    fn a_suite_may_use_the_listed_imports_and_run_itself() {
        let mut row = class_row();
        row["import_statement"] = json!(["import math", "from datetime import date"]);
        row["methods_info"][0] = json!({"method_name": "add", "method_description": "add it"});
        row["test"] = json!(
            "import unittest\nclass LedgerTest(unittest.TestCase):\n    def test_flow(self):\n        from Ledger import Ledger as L\n        self.assertEqual(L().add(math.floor(4.5)), date(2020, 1, 4).day)\nif __name__ == '__main__':\n    unittest.main()\n"
        );
        let t = candidate(&source("classeval"), &row).unwrap();
        assert_eq!(t["symbol"], "Ledger");
        assert!(t["task"].as_str().unwrap().contains("- add: add it"));
        assert_eq!(prove(&t), Ok(()));
    }

    #[test]
    fn a_long_reference_is_large_and_has_a_cell() -> io::Result<()> {
        let mut row = class_row();
        let long = "        self.n = self.n + 0\n".repeat(150);
        let answer = string(&row, "solution_code").to_owned() + "    def pad(self):\n" + &long;
        row["solution_code"] = json!(answer);
        let t = candidate(&source("classeval"), &row).unwrap();
        assert_eq!((string(&t, "size"), string(&t, "scope")), ("large", "S3"));
        let plan: Value = serde_json::from_str(include_str!("../../bench/book/plan.json"))?;
        for scope in ["S1", "S2", "S3"] {
            assert!(plan["cells"][format!("coder/conform/{scope}")].as_u64() >= Some(30));
        }
        Ok(())
    }

    #[test]
    fn pins_name_plain_paths_and_the_two_folders_of_exercism() {
        assert!(pin_name("exercises/practice/a-b/.meta/example.py"));
        assert!(pin_name("exercises/practice/a-b/.docs/instructions.md"));
        for name in [".git/config", "../LICENSE", "a//b", "/a", ".metadata/x", "a\\b"] {
            assert!(!pin_name(name), "{name}");
        }
    }

    #[test]
    fn a_symbol_is_a_list_of_names() {
        let mut t = candidate(&source("classeval"), &class_row()).unwrap();
        for symbol in ["Ledger; import os", "Ledger\nimport os", "", "1x"] {
            t["symbol"] = json!(symbol);
            assert!(
                prove(&t).is_err_and(|e| e != "reference failed"),
                "{symbol}"
            );
        }
        t["symbol"] = json!("Ledger, Ledger");
        assert_eq!(prove(&t), Ok(()));
    }

    #[test]
    fn another_licence_and_an_empty_suite_are_refused() {
        let mut other = source("classeval");
        other["spdx"] = json!("GPL-3.0-only");
        let data = BTreeMap::from([("ClassEval_data.json".to_owned(), b"[]".to_vec())]);
        let mut report = json!({"read": 0, "dropped": {}});
        assert!(items(&other, &data, &mut report, |_| Ok(())).is_err());
        assert!(items(&source("classeval"), &data, &mut report, |_| Ok(())).is_ok());
        let mut row = class_row();
        row["test"] = json!("import unittest\n");
        let t = candidate(&source("classeval"), &row).unwrap();
        assert_eq!(prove(&t).unwrap_err(), "reference failed");
        // A skeleton that already does the work teaches nothing.
        let mut t = candidate(&source("classeval"), &class_row()).unwrap();
        t["snapshot"] = json!(format!("{}# done\n", string(&t, "answer")));
        assert_eq!(prove(&t).unwrap_err(), "empty skeleton passed");
    }

    #[test]
    fn reference_must_pass_and_skeleton_must_fail() {
        let mut row = class_row();
        row["solution_code"] = json!("class Ledger:\n    pass\n");
        let t = candidate(&source("classeval"), &row).unwrap();
        let err = prove(&t).unwrap_err();
        assert!(err.contains("reference failed"), "{err}");
        row = class_row();
        row["skeleton"] = row["solution_code"].clone();
        assert_eq!(
            candidate(&source("classeval"), &row).unwrap_err(),
            "empty skeleton passed"
        );
    }
}
