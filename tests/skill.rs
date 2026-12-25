// SPDX-License-Identifier: BSD-3-Clause
//! Offline contract checks for the README, manual and installed skill.
#[path = "skill/markdown.rs"]
mod markdown;

use aeon::{history, ledger, market, report, run, sessions};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

fn examples() -> BTreeMap<String, Value> {
    let mut examples = BTreeMap::new();
    for (path, source) in documents() {
        let mut lines = source.lines();
        let mut name = "";
        while let Some(line) = lines.next() {
            if let Some(title) = line.strip_prefix("## ") {
                name = title.trim();
            }
            if line.trim().starts_with("```json") {
                let mut body = String::new();
                loop {
                    let line = lines.next().expect("unclosed JSON fence");
                    if line.trim() == "```" {
                        break;
                    }
                    body.push_str(line);
                    body.push('\n');
                }
                let value = serde_json::from_str(&body)
                    .unwrap_or_else(|err| panic!("{path:?} {name}: {err}"));
                if name.starts_with("report ") || name == "ledger report" {
                    assert!(
                        path.ends_with("skill/references/json.md"),
                        "{name}: {path:?}"
                    );
                }
                assert!(
                    examples.insert(name.to_owned(), value).is_none(),
                    "duplicate {name}"
                );
            }
        }
    }
    examples
}

fn markdown_paths(dir: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            paths.extend(markdown_paths(&entry.path()));
        } else if entry.path().extension().is_some_and(|ext| ext == "md") {
            paths.push(entry.path());
        }
    }
    paths.sort();
    paths
}

fn read_documents(paths: Vec<PathBuf>) -> Vec<(PathBuf, String)> {
    paths
        .into_iter()
        .map(|p| {
            // A checkout may hold either line ending.
            let text = fs::read_to_string(&p).unwrap().replace("\r\n", "\n");
            assert!(!text.trim().is_empty(), "{p:?}");
            (p, text)
        })
        .collect()
}

fn documents() -> Vec<(PathBuf, String)> {
    read_documents(markdown_paths(Path::new("skill")))
}

fn manual_documents() -> Vec<(PathBuf, String)> {
    let mut paths = vec![PathBuf::from("README.md")];
    paths.extend(markdown_paths(Path::new("docs/manual")));
    read_documents(paths)
}

/// A task number of the makers says nothing to a reader.
#[test]
fn the_ledger_pages_name_no_task_numbers() {
    for (page, text) in [
        ("ledger.md", include_str!("../docs/manual/ledger.md")),
        ("hosts.md", include_str!("../docs/manual/hosts.md")),
        ("json.md", include_str!("../skill/references/json.md")),
    ] {
        let words = text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-');
        let numbers: Vec<_> = words
            .filter_map(|w| Some((w, w.strip_prefix('T')?)))
            .filter(|(_, n)| (3..=4).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()))
            .map(|(w, _)| w)
            .collect();
        assert!(numbers.is_empty(), "{page}: {numbers:?}");
    }
}

// Keep operational instructions executable. The usage test checks each
// invocation's flags. Other inline code here names fields in its output.
#[test]
fn operational_references_match_outputs() {
    let examples = examples();
    let rules = include_str!("../skill/references/rules.md");
    let recipes = include_str!("../skill/references/recipes.md");
    for (doc, heading, commands, outputs) in [
        (
            rules,
            "Diagnose failures",
            &["runs", "stop"][..],
            &["runs"][..],
        ),
        (recipes, "Dispatch one task", &["run --agent"], &[]),
        (
            recipes,
            "Refill a queue",
            &["runs", "queue list"],
            &["runs", "queue list"],
        ),
        (recipes, "Review a run", &["run --summary"], &["summary"]),
        (
            recipes,
            "Read pace and value",
            &["report hourly json", "ledger cost", "ledger report"],
            &["report hourly", "ledger cost", "ledger report"],
        ),
    ] {
        let section = doc
            .split("\n## ")
            .find(|s| s.lines().next() == Some(heading))
            .unwrap_or_else(|| panic!("missing {heading}"));
        for command in commands {
            assert!(
                section.contains(&format!("aeon {command} ")),
                "{heading}: missing {command}"
            );
        }
        let mut names = BTreeSet::new();
        for output in outputs {
            if *output == "queue list" {
                let list = include_str!("../src/prompt/mod.rs")
                    .split_once("pub fn list(")
                    .unwrap()
                    .1
                    .split_once("\n}")
                    .unwrap()
                    .0;
                names.extend(output_keys(list).into_iter().map(str::to_owned));
            } else {
                fields(&examples[*output], &mut names);
            }
        }
        for span in section.split('`').skip(1).step_by(2) {
            if !span.starts_with("aeon ") {
                assert!(names.contains(span), "{heading}: unknown field {span}");
            }
        }
    }
}

// USAGE groups alternatives and uses NAME for the report registry. Expand
// those into individual routes, retaining the flags of each usage line.
#[test]
fn documented_commands_match_usage() {
    let parser = concat!(
        include_str!("../src/cli.rs"),
        include_str!("../src/cli/run.rs"),
        include_str!("../src/cli/ledger.rs")
    );
    // USAGE lives beside the zsh completion table it shares with the parser.
    let usage = include_str!("../src/completions.rs")
        .split_once("const USAGE:")
        .unwrap()
        .1
        .split_once("\";")
        .unwrap()
        .0;
    let mut routes = BTreeMap::new();
    for line in usage.split("aeon ").skip(1) {
        let mut words = line.split_whitespace();
        let commands = words.next().unwrap().trim_matches(['[', ']']);
        let second = words.next().unwrap_or("");
        let subs = if second == "NAME" && commands == "report" {
            aeon::report::registry()
                .iter()
                .map(|r| r.name())
                .chain(["NAME"])
                .collect()
        } else if second.starts_with(char::is_lowercase) {
            second.split('|').collect::<Vec<_>>()
        } else {
            vec![""]
        };
        for cmd in commands.split('|') {
            assert!(
                parser.contains(&format!("\"{cmd}\"")),
                "{cmd} missing from dispatcher"
            );
            for &sub in &subs {
                routes.entry((cmd, sub)).or_insert_with(Vec::new).push(line);
            }
        }
    }
    let mut seen = BTreeSet::new();
    let mut manual_seen = BTreeSet::new();
    let docs = documents();
    for reference in ["commands", "rules", "recipes", "json", "mcp"] {
        assert!(
            docs.iter()
                .any(|(path, _)| path.ends_with(format!("{reference}.md"))),
            "missing {reference}"
        );
    }
    let mut flags_seen = BTreeSet::new();
    for (path, _) in &docs {
        if path.starts_with("skill/references") {
            assert!(include_str!("../skill/SKILL.md").contains(&format!(
                "references/{}",
                path.file_name().unwrap().to_str().unwrap()
            )));
        }
    }
    // Prose names Aeon too. Only code in the README and manual is CLI usage.
    let manual: Vec<_> = manual_documents()
        .into_iter()
        .map(|(path, source)| {
            let commands = manual_commands(&path, &source);
            (path, commands)
        })
        .collect();
    let command_reference = Path::new("docs/manual/commands.md");
    let list = &manual
        .iter()
        .find(|(path, _)| path == command_reference)
        .unwrap()
        .1;
    for switch in ["aeon --help", "aeon -h"] {
        assert!(
            list.lines().any(|l| l == switch),
            "{command_reference:?}: {switch}"
        );
    }
    for (path, text) in docs.iter().chain(&manual) {
        for line in text.lines() {
            // Includes fenced shell recipes and the embedded MCP invocation.
            for example in line.split("aeon ").skip(1) {
                let example = example
                    .split(['`', '"'])
                    .next()
                    .unwrap()
                    .split(" -- ")
                    .next()
                    .unwrap();
                let mut words = example.split_whitespace();
                let cmd = words.next().unwrap();
                if cmd == "--" {
                    continue;
                } // client registration name
                if matches!(cmd, "--help" | "-h") {
                    assert!(parser.contains(&format!("\"{cmd}\"")));
                    continue;
                }
                // In prose, the README and manual may name a group by itself.
                if !path.starts_with("skill")
                    && path != command_reference
                    && example == cmd
                    && !routes.contains_key(&(cmd, ""))
                    && routes.keys().any(|route| route.0 == cmd)
                {
                    continue;
                }
                let id = |w: &str| w.starts_with(char::is_lowercase) || w == "NAME";
                // The word is an argument when the command has no subcommands
                // (`aeon event change.merged`).
                let has_subs = routes.keys().any(|r| r.0 == cmd && !r.1.is_empty());
                let sub = words.next().filter(|w| has_subs && id(w)).unwrap_or("");
                let lines = routes
                    .get(&(cmd, sub))
                    .unwrap_or_else(|| panic!("{path:?}: unknown command {example}"));
                let module = match cmd {
                    "bench" => concat!(
                        include_str!("../src/bench.rs"),
                        include_str!("../src/book/mod.rs"),
                        include_str!("../src/bench/rate.rs")
                    ),
                    "market" => include_str!("../src/market/storage.rs"),
                    "record" => include_str!("../src/store/record.rs"),
                    "prompt" | "queue" | "tune" => include_str!("../src/prompt/mod.rs"),
                    "profile" => include_str!("../src/profile/mod.rs"),
                    "agents" => include_str!("../src/agents/registry.rs"),
                    "chat" => include_str!("../src/chat/cli.rs"),
                    "mcp" => include_str!("../src/mcp.rs"),
                    "completions" => "\"zsh\"",
                    "log" => concat!(
                        include_str!("../src/run/scrub.rs"),
                        include_str!("../src/run/output.rs")
                    ),
                    "strike" | "flag" | "validate" | "invalidate" | "dispute" => {
                        include_str!("../src/strike/feedback.rs")
                    }
                    "identity" => concat!(
                        include_str!("../src/identity/cli.rs"),
                        include_str!("../src/identity/keyring.rs"),
                        include_str!("../src/identity/lookup.rs")
                    ),
                    "host" => include_str!("../src/host/cli.rs"),
                    "config" => include_str!("../src/settings/cli.rs"),
                    "service" => include_str!("../src/service.rs"),
                    "setup" => include_str!("../src/setup.rs"),
                    "install" => include_str!("../src/install.rs"),
                    "target" | "sign" | "apply" => include_str!("../src/target.rs"),
                    "report" => include_str!("../src/report.rs"),
                    "tools" => include_str!("../src/tools.rs"),
                    "hibernate" | "wake" => include_str!("../src/run/hibernate.rs"),
                    "ledger" if matches!(sub, "audit" | "nightly") => {
                        include_str!("../src/ledger/audit.rs")
                    }
                    "ledger" if matches!(sub, "verify" | "head") => {
                        concat!(include_str!("../src/chain/cli.rs"), "\"verify\" \"head\"")
                    }
                    "ledger" if sub == "anchor" => {
                        concat!(include_str!("../src/chain/anchor/cli.rs"), "\"anchor\"")
                    }
                    _ => parser,
                };
                let source = module.split("mod tests {").next().unwrap();
                if !sub.is_empty() && (cmd != "report" || sub == "list") {
                    assert!(
                        source.contains(&format!("\"{sub}\"")),
                        "{cmd} {sub} missing from parser"
                    );
                }
                // `--log` is read before the command's own flags.
                let passes = matches!((cmd, sub), ("bench", "run") | ("tune", ""));
                let flags: Vec<_> = example
                    .split_whitespace()
                    .map(|w| w.trim_matches(['[', ']', '.']))
                    .filter(|w| w.starts_with("--"))
                    .collect();
                flags_seen.extend(flags.iter().copied());
                assert!(
                    lines.iter().any(|line| flags.iter().all(|flag| {
                        line.split(|c: char| !(c.is_alphanumeric() || c == '-'))
                            .any(|w| w == *flag)
                            && (source.contains(&format!("\"{flag}\""))
                                || cmd == "bench"
                                    && include_str!("../src/book/runner.rs")
                                        .contains(&format!("\"{flag}\""))
                                || passes
                                    && include_str!("../src/log.rs")
                                        .contains(&format!("== \"{flag}\"")))
                    })),
                    "{path:?}: flags in {example}"
                );
                if cmd == "report" {
                    for format in words.filter(|w| w.starts_with(char::is_lowercase)) {
                        assert!(
                            lines
                                .iter()
                                .any(|l| l.split(['[', ']', '|']).any(|f| f == format))
                                && source.contains(&format!("\"{format}\"")),
                            "{example}"
                        );
                    }
                }
                if path == Path::new("skill/references/commands.md") {
                    seen.insert((cmd, sub));
                } else if path == command_reference {
                    manual_seen.insert((cmd, sub));
                }
            }
        }
    }
    for (_, text) in &docs {
        for span in text.split('`').skip(1).step_by(2) {
            if let Some(flag) = span
                .split_whitespace()
                .next()
                .filter(|w| w.starts_with("--") && w.len() > 2)
            {
                assert!(
                    flags_seen.contains(flag),
                    "standalone flag missing from checked invocations: {flag}"
                );
            }
        }
    }
    for (file, seen) in [
        (Path::new("skill/references/commands.md"), seen),
        (command_reference, manual_seen),
    ] {
        let missing: Vec<_> = routes
            .keys()
            .filter(|route| route.1 != "NAME" && !seen.contains(*route))
            .collect();
        assert!(missing.is_empty(), "missing from {file:?}: {missing:?}");
    }
}

/// Manual and README `aeon ...` code spans and examples, one invocation per line.
/// `a|b` alternatives of a subcommand become one invocation each.
fn manual_commands(path: &Path, source: &str) -> String {
    let mut found = Vec::new();
    let mut fenced = false;
    let mut prose = String::new();
    for line in source.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        } else if fenced {
            found.push(line.trim().to_owned());
            // A JSON configuration can embed its shell command as a string.
            found.extend(
                line.split('"')
                    .skip(1)
                    .step_by(2)
                    .filter(|field| field.starts_with("aeon "))
                    .map(str::to_owned),
            );
        } else if line.starts_with("    aeon ") {
            found.push(line.trim().to_owned());
        } else {
            prose.push_str(line);
            prose.push('\n');
        }
    }
    assert!(!fenced, "unclosed fence in {path:?}");
    for span in prose.split('`').skip(1).step_by(2) {
        // A span may wrap over lines.
        found.push(span.split_whitespace().collect::<Vec<_>>().join(" "));
    }
    let mut out = String::new();
    for command in found.iter().filter(|c| c.starts_with("aeon ")) {
        let mut words: Vec<_> = command.split(' ').collect();
        let subs = words.get(2).copied().unwrap_or("");
        if subs.contains('|') && !subs.starts_with(['[', '-']) {
            for sub in subs.split('|') {
                words[2] = sub;
                out.push_str(&words.join(" "));
                out.push('\n');
            }
        } else {
            out.push_str(command);
            out.push('\n');
        }
    }
    out
}

// The version lives in Cargo.toml only, and the lock entry names the same
// one. A release (an even SUB) has a CHANGELOG section of its own; a
// development build (an odd SUB) has its changes under Unreleased.
#[test]
fn version_is_the_same_everywhere() {
    let version = env!("CARGO_PKG_VERSION");
    let lock = include_str!("../Cargo.lock").replace("\r\n", "\n");
    assert!(
        lock.contains(&format!("name = \"aeon\"\nversion = \"{version}\"\n")),
        "Cargo.lock does not hold aeon {version}"
    );
    let newest = include_str!("../CHANGELOG.md")
        .lines()
        .filter_map(|l| l.strip_prefix("## "))
        .filter_map(|l| l.split_whitespace().next())
        .find(|v| *v != "Unreleased");
    let shown = env!("AEON_VERSION");
    let sub: u32 = env!("CARGO_PKG_VERSION_PATCH").parse().unwrap();
    if sub.is_multiple_of(2) {
        assert_eq!(newest, Some(shown), "newest CHANGELOG.md section");
    } else {
        assert_ne!(newest, Some(shown), "a development build is no release");
        assert!(include_str!("../CHANGELOG.md").contains("\n## Unreleased"));
    }
}

#[test]
fn mcp_tools_and_arguments_match_server() {
    let reply = aeon::mcp::handle(
        std::path::Path::new("."),
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    )
    .unwrap();
    let tools = reply["result"]["tools"].as_array().unwrap();
    let mut names = BTreeSet::new();
    for row in include_str!("../skill/references/mcp.md")
        .lines()
        .filter(|l| l.starts_with("| `"))
    {
        let name = row.split('`').nth(1).unwrap();
        assert!(names.insert(name));
        let tool = tools
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("{name}"));
        let args = tool["inputSchema"]["properties"].as_object().unwrap();
        let column = row.split('|').nth(2).unwrap();
        let documented: Vec<_> = column.split('`').skip(1).step_by(2).collect();
        for arg in args.keys() {
            assert!(column.contains(&format!("`{arg}`")), "{name}: {arg}");
        }
        for arg in documented.into_iter().filter(|a| *a != "today") {
            assert!(args.contains_key(arg), "{name}: {arg}");
        }
    }
    assert_eq!(names.len(), tools.len());
}

// Some optional shapes (calibration, benchmark jobs, archive manifests)
// require launching workers or mutating real state to produce. Match their
// key names against the owning module, excluding comments and test bodies.
fn literals(src: &str) -> BTreeSet<&str> {
    src.lines()
        .take_while(|l| !l.starts_with("mod tests {") && !l.starts_with("mod tier_tests {"))
        .filter(|l| !l.trim_start().starts_with("//"))
        .flat_map(|l| l.split('"').skip(1).step_by(2))
        .collect()
}

// Recognize json! object keys and assignments to Value slots. A read of
// the old name elsewhere in the same module must not mask a writer rename.
fn output_keys(src: &str) -> BTreeSet<&str> {
    let mut result = BTreeSet::new();
    for line in src
        .lines()
        .take_while(|l| !l.starts_with("mod tests {") && !l.starts_with("mod tier_tests {"))
    {
        if line.trim_start().starts_with("//") {
            continue;
        }
        let mut parts = line.split('"').skip(1);
        while let (Some(key), Some(rest)) = (parts.next(), parts.next()) {
            if rest.trim_start().starts_with(':') || rest.starts_with("] =") {
                result.insert(key);
            }
        }
    }
    result
}

fn fields(value: &Value, names: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                names.insert(k.clone());
                fields(v, names);
            }
        }
        Value::Array(list) => {
            for v in list {
                fields(v, names);
            }
        }
        _ => {}
    }
}

#[test]
fn inline_json_fields_match_producers() {
    let examples = examples();
    let mut known = BTreeSet::new();
    let log = include_str!("../src/run/log.rs")
        .split("impl ActionLog {")
        .nth(1)
        .unwrap()
        .split("impl Drop")
        .next()
        .unwrap();
    known.extend(log.split("\\\"").skip(1).step_by(2).map(str::to_owned));
    let mut action = BTreeSet::new();
    fields(&examples["action"], &mut action);
    assert!(
        action.is_subset(&known),
        "action fields missing from writer: {:?}",
        action.difference(&known).collect::<Vec<_>>()
    );
    for example in examples.values() {
        fields(example, &mut known);
    }
    let mut errors = BTreeSet::new();
    let docs = documents();
    for (path, text) in &docs {
        for section in text.split("\n## ") {
            let title = section.lines().next().unwrap_or("");
            let modules: &[&str] = match title {
                "records.db" => &["ledger/archive", "ledger/source/pack"],
                "queue list" => &["prompt/mod", "prompt/tags"],
                "bench run" => &["bench", "bench/pass", "bench/attempt"],
                "ledger verify" => &[
                    "chain/check",
                    "chain/cli",
                    "chain/follow",
                    "chain/anchor",
                    "chain/anchor/judge",
                    "identity",
                    "identity/audit",
                    "identity/who",
                ],
                "left_out" | "strike" => &["strike", "strike/feedback"],
                "identity" => &[
                    "identity",
                    "identity/cli",
                    "identity/lookup",
                    "identity/keyring",
                    "identity/online",
                    "identity/source",
                ],
                "host" => &["host", "host/cli", "machine/parts"],
                "doctor" => &["identity/cli", "sign/chip"],
                "config" => &["settings/cli"],
                "setup" => &["setup/look", "settings/cli"],
                "run record" => &["run/record", "run/explain", "identity/who"],
                "bench import" => &["prompt/tune/evidence"],
                "bench verify --json" => &["bench/grade"],
                "bench schedule" => &["bench/schedule"],
                "bench report" => &["bench/report"],
                "profile" => &["profile/mod"],
                "market basket" => &["market/basket"],
                _ if title.starts_with("prompt compile ") => &["prompt/compile"],
                _ if title.starts_with("prompt ab ") => &["prompt/ab"],
                _ if title.starts_with("prompt select ") => &["prompt/mod", "prompt/ab"],
                _ if title.starts_with("prompt tune-step ") => &["prompt/pid"],
                _ if title.starts_with("tune ") => &[
                    "prompt/tune",
                    "prompt/tune/measure",
                    "prompt/tune/probation",
                    "prompt/tune/spend",
                    "prompt/tune/sweeps",
                    "prompt/pid",
                    "prompt/effort",
                ],
                _ if path.ends_with("mcp.md") => &["mcp/tools", "mcp", "strike"],
                _ => &[],
            };
            let mut keys = BTreeSet::new();
            for module in modules {
                let src = fs::read_to_string(format!("src/{module}.rs")).unwrap();
                keys.extend(output_keys(&src).into_iter().map(str::to_owned));
                // Roster fields are inputs. Report windows are dynamic keys.
                if matches!(
                    *module,
                    "bench/schedule"
                        | "bench/report"
                        | "run/record"
                        | "strike"
                        | "strike/feedback"
                        | "machine/parts"
                ) {
                    keys.extend(literals(&src).into_iter().map(str::to_owned));
                }
            }
            let mut documented = BTreeSet::new();
            for span in section.split('`').skip(1).step_by(2) {
                if !span.starts_with('{') {
                    continue;
                }
                // Inline shorthand writes bare or quoted keys after { and ,
                // with ? for optional fields and capitals for dynamic maps.
                for part in span.split(['{', ',']).skip(1) {
                    let key = part
                        .trim_start()
                        .trim_start_matches('"')
                        .split(|c: char| !c.is_alphanumeric() && c != '_')
                        .next()
                        .unwrap();
                    if key.is_empty()
                        || key.starts_with(char::is_numeric)
                        || matches!(key, "ID" | "T1" | "NAME" | "STATE" | "hi" | "KIND")
                    {
                        continue;
                    }
                    if !keys.contains(key) {
                        errors.insert(format!("{title}: {key}"));
                    }
                    documented.insert(key.to_owned());
                }
            }
            // These sections describe complete objects. Catch additions and
            // deletions as well as renames, including both compiler outcomes.
            let expression = match title {
                "bench run" => Some(
                    include_str!("../src/bench/pass.rs")
                        .split_once("let mut header = json!({")
                        .unwrap()
                        .1
                        .split_once("crate::files::replace(")
                        .unwrap()
                        .0,
                ),
                _ if title.starts_with("prompt compile ") => Some(
                    include_str!("../src/prompt/compile.rs")
                        .split_once("fn refuse(")
                        .unwrap()
                        .1,
                ),
                _ if title.starts_with("prompt select ") => Some(
                    include_str!("../src/prompt/mod.rs")
                        .split_once("crate::canonical::to_string_pretty(&json!({")
                        .unwrap()
                        .1
                        .split_once("pub fn execute_tune_cmd")
                        .unwrap()
                        .0,
                ),
                _ => None,
            };
            if let Some(expr) = expression {
                for key in output_keys(expr) {
                    if !documented.contains(key) {
                        errors.insert(format!("{title}: undocumented {key}"));
                    }
                }
            }
            known.extend(documented);
        }
    }
    // Backticked field mentions outside the shapes must also resolve.
    for module in [
        "git",
        "sessions/mod",
        "mcp",
        "cli",
        "cli/run",
        "bench",
        "bench/attempt",
        "bench/grade",
        "bench/launch",
        "bench/outcome",
        "bench/pass",
        "bench/spend",
        "bench/suites",
        "brief",
        "ledger/db",
        "ledger/cost",
        "ledger/archive",
        "ledger/source/pack",
        "chain/check",
        "chain/anchor",
        "chain/anchor/judge",
        "run",
        "run/evaluate",
        "run/policy",
        "run/log",
        "run/condition",
        "mcp/tools",
        "mcp/reports",
        "prompt/tune",
        "prompt/tune/evidence",
        "prompt/tune/measure",
        "prompt/tune/probation",
        "prompt/tune/runner",
        "prompt/tune/spend",
        "prompt/tune/sweeps",
        "prompt/context",
        "prompt/pid",
        "prompt/mod",
        "prompt/tags",
        "profile/mod",
        "report/figures",
        "report/hourly",
        "report/gitlines",
        "report/value",
        "report/pace",
        "log",
        "cause",
        "strike",
        "strike/feedback",
        "identity",
        "identity/cli",
        "identity/audit",
        "identity/who",
        "identity/lookup",
        "identity/keyring",
        "identity/online",
        "identity/source",
        "run/explain",
        "target",
    ] {
        let src = fs::read_to_string(format!("src/{module}.rs")).unwrap();
        known.extend(literals(&src).into_iter().map(str::to_owned));
    }
    for (_, text) in &docs {
        for span in text.split('`').skip(1).step_by(2) {
            if span.is_empty()
                || !span
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
            {
                continue;
            }
            let key = span.rsplit('.').next().unwrap();
            // Client names, files, SQL columns and non-JSON labels.
            if matches!(
                span,
                "DeepSeek"
                    | "REPORT.md"
                    | "actions.jsonl"
                    | "_base"
                    | "records.db"
                    | "market_avg"
                    | "mcpServers"
                    | "mcphost"
                    | "ollmcp"
                    | "percent"
                    | "plan_usd"
                    | "pool_key"
                    | "repo_commit"
                    | "repo_index"
                    | "skipped"
                    | "worker"
            ) {
                continue;
            }
            if !known.contains(key) && aeon::agents::session_client(span).is_none() {
                errors.insert(span.to_owned());
            }
        }
    }
    assert!(errors.is_empty(), "unrecognized skill names: {errors:?}");
}

struct Scratch(aeon::scratch::Scratch);

// The private brief row builder has no public decoder. Check its emitted keys
// in both directions, scoped to the
// serializer expression so unrelated uses cannot mask a field rename.
fn keys(value: &Value, expression: &str) {
    let parts: Vec<_> = expression.split('"').skip(1).collect();
    let mut actual: Vec<_> = parts
        .as_chunks::<2>()
        .0
        .iter()
        .filter(|pair| pair[1].trim_start().starts_with(':'))
        .map(|pair| pair[0])
        .collect();
    actual.sort_unstable();
    let mut expected: Vec<_> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    expected.sort_unstable();
    assert_eq!(expected, actual);
}

fn names(value: &Value) -> BTreeSet<&String> {
    value.as_object().unwrap().keys().collect()
}

#[test]
fn reference_json_matches_crate() {
    let docs = examples();
    let path = aeon::scratch::test_dir("skill");
    let dir = Scratch(path);
    let root = &dir.0;
    assert_eq!(docs["runs"].as_array().unwrap().len(), 1);
    for row in [&docs["runs"][0], &docs["watch"]] {
        assert_eq!(row["schema"], run::SCHEMA);
        row["last_progress"]
            .as_str()
            .unwrap()
            .parse::<chrono::DateTime<chrono::Utc>>()
            .unwrap();
        assert!(include_str!("../src/run/watchdog.rs").contains(&format!("=> {}", row["state"])));
    }
    let policy = root.join("policy.json");
    fs::write(&policy, docs["policy"].to_string()).unwrap();
    let action = &docs["action"];
    let actions = format!(
        r#"{{"type":"start","schema":1,"agent":"Codex","task":"T1","run_id":"r1"}}
{{"type":"proc_start","schema":1,"pid":1,"run_id":"r1"}}
{{"type":"resources","schema":1,"cpu_ms":45,"peak_memory":4096,"io_bytes":512,"run_id":"r1"}}
{action}
"#
    );
    fs::write(root.join("actions.jsonl"), actions).unwrap();
    let mut out = Vec::new();
    // Its own folder is the state dir too, so the user's is not read.
    run::supervise::runs(root, root, Some(&policy), &mut out).unwrap();
    let mut rows: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(names(&docs["runs"][0]), names(&rows[0]));
    rows[0].as_object_mut().unwrap().remove("flag_details");
    assert_eq!(names(&docs["watch"]), names(&rows[0]));
    let summary = run::summarize(root, &[]).unwrap();
    assert_eq!(
        docs["summary"],
        serde_json::from_str::<Value>(&summary.to_json()).unwrap()
    );
    assert_eq!(
        *action,
        json!({"schema":summary.schema,"type":"end","ts":"2026-01-01T00:00:02.000Z","run_id":summary.run_id,"exit_code":summary.exit_code,"duration_ms":summary.duration_ms,"timed_out":false,"stopped":false})
    );

    let turn = sessions::Turn {
        turn_id: Some("t1".into()),
        model: Some("m".into()),
        usage: sessions::Usage {
            input_tokens: Some(12),
            cached_input_tokens: Some(4),
            output_tokens: Some(6),
            reasoning_output_tokens: None,
        },
        ..Default::default()
    };
    let report = sessions::Report {
        sessions: vec![sessions::Session {
            session_id: Some("s1".into()),
            run_id: None,
            turns: vec![turn],
            summary: None,
            span: None,
        }],
        ..Default::default()
    };
    assert_eq!(docs["sessions"], report.to_json());

    // Replay independent inputs because Ledger retains arbitrary stage fields.
    let lines = r#"{"event":"end","run_id":"r1","agent":"Codex","task":"T1","ts":"2026-01-01T00:00:02Z","exit":0}
{"event":"verdict","run_id":"r1","verdict":"done"}
{"event":"outcome","run_id":"r1","result":"landed"}
{"event":"probe","agent":"Codex","window":"weekly","resets_at":"2026-01-07T00:00:00Z","used_pct":40}
{"event":"balance","agent":"Meter","usd_remaining":8}"#;
    let replay = ledger::read(lines.as_bytes()).unwrap();
    assert_eq!(docs["ledger"], replay.to_json());
    let date = "2026-01-01".parse().unwrap();
    // The history wrapper is private and writes a journal. Check the
    // envelope against its writer before comparing the aggregate below.
    let envelope = output_keys(include_str!("../src/history/storage.rs"));
    for key in docs["history"].as_object().unwrap().keys() {
        assert!(envelope.contains(key.as_str()), "history: {key}");
    }
    let days = history::aggregate(
        &replay,
        &Default::default(),
        &Value::Null,
        &Default::default(),
        date,
        date,
    );
    assert_eq!(
        docs["history"],
        json!({"schema":1,"torn_line_dropped":false,"corrupt_lines":0,"malformed":replay.malformed,"git_configured":false,"days":[{"date":date.to_string(),"rows":days[&date]}]})
    );

    fs::write(
        root.join("openrouter.json"),
        r#"{"data":[{"id":"openai/gpt-5.4","pricing":{"prompt":"0.000003","completion":"0.000012"}}]}"#,
    ).unwrap();
    let snapshot = market::execute(vec![
        "refresh".into(),
        "--offline".into(),
        "--saved".into(),
        root.into(),
        "--root".into(),
        root.into(),
        "--date".into(),
        "2026-01-01".into(),
    ])
    .unwrap();
    assert_eq!(
        docs["market"],
        serde_json::from_str::<Value>(&snapshot).unwrap()
    );

    let costs = root.join("costs");
    aeon::scratch::copy_tree(std::path::Path::new("tests/fixtures/ledger-cost"), &costs);
    assert_eq!(
        docs["ledger cost"],
        aeon::ledger::cost::report(&costs).unwrap()
    );

    let ledger = rusqlite::Connection::open_in_memory().unwrap();
    ledger.execute_batch(aeon::ledger::db::SCHEMA).unwrap();
    ledger.execute_batch(aeon::ledger::cost::SCHEMA).unwrap();
    aeon::ledger::survival::ensure_columns(&ledger).unwrap();
    ledger
        .execute_batch(
            "INSERT INTO dispatch (run_id, task, agent, model) VALUES ('r1','T1','codex','m1');
             INSERT INTO run (run_id, tokens_in, tokens_out) VALUES ('r1',100000,10000);
             INSERT INTO landing (run_id, commit_id, lines_added, lines_removed) VALUES ('r1','c1',100,0);
             INSERT INTO survival (commit_id, check_date, lines_alive, days, test_alive, code_alive)
               VALUES ('c1','d0',100,0,20,80), ('c1','d7',80,7,10,70);
             INSERT INTO task_cost (task, true_usd) VALUES ('T1', 2.0);",
        )
        .unwrap();
    let market = aeon::ledger::cost::Market {
        date: "2026-12-17".into(),
        input: 1e-6,
        output: 4e-6,
        cache_read: None,
    };
    let ledger_report =
        ledger::report::compute(&ledger, Some(&market), &Default::default()).unwrap();
    assert_eq!(docs["ledger report"], ledger_report);

    // report hourly: the example's keys are the document's, section by section
    // (fixture root, no records.db, so value and ledger name it missing).
    let hourly = aeon::report::hourly::document_with(
        std::path::Path::new("src/report/fixtures/hourly"),
        "2026-12-17".parse().unwrap(),
        "2026-12-17T18:00:00Z".parse().unwrap(),
        &[],
    )
    .unwrap();
    let ex = &docs["report hourly"];
    let mut nested = BTreeSet::new();
    fields(ex, &mut nested);
    let mut emitted = BTreeSet::new();
    fields(&hourly, &mut emitted);
    // The empty-repository fixture lacks Git, market and controller data.
    for module in [
        "report/hourly",
        "report/gitlines",
        "report/value",
        "report/pace",
        "log",
        "prompt/pid",
    ] {
        let src = fs::read_to_string(format!("src/{module}.rs")).unwrap();
        emitted.extend(output_keys(&src).into_iter().map(str::to_owned));
    }
    assert!(
        nested.is_subset(&emitted),
        "unknown hourly fields: {:?}",
        nested.difference(&emitted).collect::<Vec<_>>()
    );
    // Sorted: the printed document is canonical JSON, whatever order the map keeps.
    let names = |v: &Value| {
        let mut k = v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        k.sort();
        k
    };
    for s in [
        "cover",
        "weekly",
        "by_agent",
        "by_agent_7d",
        "prompt_levels",
        "value",
        "pacing",
        "ledger",
        "needs_you",
    ] {
        assert_eq!(names(&ex[s]), names(&hourly[s]), "{s}");
    }
    assert_eq!(
        names(&ex["by_agent"]["rows"][0]),
        names(&hourly["by_agent"]["rows"][0])
    );
    assert_eq!(
        names(&ex["needs_you"]["items"][0]),
        names(&hourly["needs_you"]["items"][0])
    );
    assert_eq!(ex["cover"]["usd"], hourly["cover"]["usd"]);
    assert_eq!(ex["not_ported"], hourly["not_ported"]);

    fs::create_dir(aeon::store::ledger_dir(root)).unwrap();
    fs::write(
        aeon::store::ledger_dir(root).join("week.jsonl"),
        r#"{"ts":"2026-12-14T09:00:00Z","event":"start","model":"m1","run_id":"r1","agent":"Codex","task":"T1"}
{"ts":"2026-12-14T10:00:00Z","event":"end","run_id":"r1","exit":0,"wall_s":3600,"cost_usd":2}
{"ts":"2026-12-14T11:00:00Z","event":"outcome","run_id":"r1","result":"landed","landed_added":80,"landed_removed":20}
{"ts":"2026-12-14T12:00:00Z","event":"probe","agent":"Codex","window":"weekly","used_pct":30,"resets_at":"2026-12-18T00:00:00Z"}
"#,
    )
    .unwrap();
    let day = "2026-12-15".parse().unwrap();
    let weekly = report::weekly::document(root, day).unwrap();
    let agent = report::agent::document(root, "Codex", day).unwrap();
    let usage = report::find("usage").unwrap();
    let usage = usage.data(root, Some(day)).unwrap();
    for entry in report::registry() {
        let name = entry.name();
        let title = match name {
            "ledger" => "ledger report".to_owned(),
            _ => format!("report {name}"),
        };
        let actual = match name {
            "ledger" => &ledger_report,
            "hourly" => &hourly,
            "weekly" => &weekly,
            "agent" => &agent,
            "usage" => &usage,
            _ => panic!("add a fixture for report {name}"),
        };
        let example = docs
            .get(&title)
            .unwrap_or_else(|| panic!("missing {title} in json.md"));
        assert_eq!(names(example), names(actual), "{title}");
    }
    let account = |of: &Value| of["accounts"][0].clone();
    let [example, actual] = [&docs["report usage"], &usage].map(account);
    assert_eq!(names(&example), names(&actual));
    for of in ["people", "orchestrators", "os_accounts"] {
        assert_eq!(names(&example[of][0]), names(&actual[of][0]), "{of}");
    }
    assert_eq!(docs["report weekly"], weekly);
    assert_eq!(docs["report agent"], agent);
    let old = Some("2026-12-20T08:00:00.000000000Z".to_owned());
    let mut quota = serde_json::json!(aeon::sessions::Quota {
        agent: "Codex".into(),
        window: "weekly".into(),
        used_pct: 96.,
        resets_at: old.clone(),
        observed_at: "2026-12-19T17:00:00.000000000Z".into(),
        source: "rollout".into(),
        unavailable_since: old.clone(),
        probe_failed_at: old,
    });
    quota["reading_id"] = "Codex:weekly".into(); // added by `aeon quota` alone
    let (mut shown, mut written) = (BTreeSet::new(), BTreeSet::new());
    fields(&docs["quota"], &mut shown);
    fields(&quota, &mut written);
    assert_eq!(shown, written);
    // One tool, as the ledger has it.
    let other = aeon::scratch::test_dir("skill-tools");
    fs::create_dir(aeon::store::ledger_dir(&other)).unwrap();
    fs::write(
        aeon::store::records_file(&other),
        r#"{"event":"tool","ts":"2026-12-24T08:00:00Z","tool":"claude","os_account":"a-3fa9c1"}"#,
    )
    .unwrap();
    let args = ["--json".into(), "--root".into(), other.as_os_str().into()];
    let tools: Value = serde_json::from_str(&aeon::tools::execute(args.into()).unwrap()).unwrap();
    assert_eq!(names(&docs["tools"]), names(&tools));
    assert_eq!(names(&docs["tools"]["tools"][0]), names(&tools["tools"][0]));
    assert_eq!(docs.len(), 18, "each example needs a contract check");

    let brief = include_str!("../src/brief.rs");
    let row = brief
        .split("let mut row = json!({")
        .nth(1)
        .unwrap()
        .split("});")
        .next()
        .unwrap();
    keys(&docs["export"], row);
    let pool = brief
        .split("let mut entry = json!({")
        .nth(1)
        .unwrap()
        .split("});")
        .next()
        .unwrap();
    keys(&docs["export"]["quota"][0], pool);
}

#[test]
fn live_reference_covers_resource_columns() {
    let live = include_str!("../skill/references/json.md")
        .split_once("## live")
        .expect("missing live section")
        .1
        .split("\n## ")
        .next()
        .unwrap();
    for column in ["Handles", "FDs", "Net", "Conn", "In", "Out"] {
        assert!(
            live.split(|c: char| !c.is_alphabetic())
                .any(|word| word == column),
            "missing {column}"
        );
    }
}
