// SPDX-License-Identifier: BSD-3-Clause
//! Pinned, offline grading of supervised agent attempts.
use crate::log::{self, Level};
use crate::run::{self, RunOutcome, RunRequest, watchdog::Limits};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

mod failures;
mod report;
pub(crate) mod reviewer;
mod schedule;
mod tester;
pub use schedule::plan as plan_schedule;
#[cfg(test)]
mod tests;

pub(crate) const DEFAULT_TEMPLATE: &str = "T1-v1";

/// A batch measures one role. Tasks inherit it unless explicitly labelled.
/// Keep the default implicit in pinned coder suites to preserve their hashes.
pub(crate) fn role(doc: &Value) -> io::Result<&'static str> {
    match doc.get("role") {
        None => Ok("coder"),
        Some(r) if r == "coder" => Ok("coder"),
        Some(r) if r == "reviewer" => Ok("reviewer"),
        Some(r) if r == "tester" => Ok("tester"),
        Some(r) if r == "ui-docs" => Ok("ui-docs"),
        _ => Err(invalid()),
    }
}

fn suite_role(suite: &Value) -> io::Result<&'static str> {
    let name = role(suite)?;
    for task in suite["tasks"].as_array().ok_or_else(invalid)? {
        if task.get("role").is_some() && role(task)? != name {
            return Err(invalid());
        }
    }
    Ok(name)
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "invalid bench arguments or data",
    )
}

struct Config {
    prompt_sweep: Option<(crate::prompt::sweep::Setting, usize)>,
    /// Effort level passed to the CLI (`--effort`), where it takes one.
    effort: Option<String>,
    /// Attempts of a stopped pass to keep (judged ones are not re-run).
    resume: Option<Value>,
    /// Tuning consumes partial documents and stops at the first timeout.
    tuning: bool,
    root: PathBuf,
    agent: String,
    model: String,
    provider: String,
    trials: usize,
    /// `-- COMMAND`: run as given with the prompt appended; else the agent's
    /// own non-interactive launch ([`agent_launch`]).
    program: Option<OsString>,
    args: Vec<OsString>,
    timeout: Duration,
    /// `--price IN,OUT`: dollars per million tokens, used when neither a
    /// usage file nor the CLI's own cost line gives the attempt's dollars.
    price: Option<(f64, f64)>,
    /// `--pace N`: at most N attempt starts per minute (free model pools).
    pace: Option<f64>,
    /// `--model-settings FILE`: the aider model settings dispatch uses.
    settings: Option<PathBuf>,
    /// `--max-usd D`: stop the pass once its dollars pass D (checked after
    /// every attempt; unknown dollars count `UNKNOWN_ATTEMPT_USD`).
    max_usd: Option<f64>,
    /// `--context SPEC`: a context-sweep setting (prompt::context).
    context: Option<crate::prompt::context::Setting>,
    /// `--trial-index N`: the first trial's number (a sweep runs one trial
    /// per call, the trial loop outside).
    first_trial: usize,
}

/// Fewest trials a calibration suite runs (one trial of 12 cannot tell a
/// 0.7 agent from a 0.9 one).
pub const CALIBRATION_TRIALS: usize = 3;
/// Per-task timeout of a bench attempt, seconds, unless `--timeout` says.
pub const TASK_TIMEOUT_S: u64 = 900;

include!("book/entry.rs");

/// The flag pair that invokes Aeon as a benchmarker.
pub const BENCHMARK_MODE: [&str; 2] = ["--mode", "benchmark"];

/// Benchmarking happens only in benchmark mode, never as a side effect:
/// `bench run` (any suite) is refused unless its flags (before `--`) carry
/// `--mode benchmark`. The pair is removed; other ops pass unchanged.
pub fn benchmark_mode(mut args: Vec<OsString>) -> io::Result<Vec<OsString>> {
    if args.first().is_none_or(|op| op != "run") {
        return Ok(args);
    }
    let end = args.iter().position(|x| x == "--").unwrap_or(args.len());
    let at = args[..end]
        .windows(2)
        .position(|p| p[0] == BENCHMARK_MODE[0] && p[1] == BENCHMARK_MODE[1]);
    match at {
        Some(i) => {
            args.drain(i..i + 2);
            Ok(args)
        }
        None => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "bench run benchmarks only in benchmark mode: pass --mode benchmark",
        )),
    }
}

pub(crate) fn calibration_batch(args: Vec<OsString>) -> io::Result<Value> {
    execute_inner(args, true, None)
}

pub(crate) fn prompt_batch(
    args: Vec<OsString>,
    setting: crate::prompt::sweep::Setting,
    window: usize,
) -> io::Result<Value> {
    execute_inner(args, true, Some((setting, window)))
}

/// `--root`, else the state dir: `import` and `failures` read the whole state
/// dir, the other actions its bench folder, where profile and MCP look.
pub(crate) fn root_of(op: &str, given: Option<PathBuf>) -> PathBuf {
    given.unwrap_or_else(|| {
        let state = crate::store::default_root();
        if op == "import" || op == "failures" {
            state
        } else {
            crate::store::bench(state)
        }
    })
}

fn execute_inner(
    args: Vec<OsString>,
    tuning: bool,
    prompt_sweep: Option<(crate::prompt::sweep::Setting, usize)>,
) -> io::Result<Value> {
    let mut args = args.into_iter();
    let op = args.next().ok_or_else(invalid)?;
    let root = |opts: &mut BTreeMap<String, String>| {
        root_of(
            op.to_str().unwrap_or_default(),
            opts.remove("--root").map(PathBuf::from),
        )
    };
    let import = if op == "import" {
        Some(PathBuf::from(
            args.next()
                .filter(|s| !s.is_empty() && !s.to_string_lossy().starts_with("--"))
                .ok_or_else(invalid)?,
        ))
    } else {
        None
    };
    let mut opts = BTreeMap::new();
    let mut command = None;
    let mut json = false;
    while let Some(flag) = args.next() {
        if flag == "--" {
            command = Some(args.next().ok_or_else(invalid)?);
            break;
        }
        if flag == "--json" && !json {
            json = true;
            continue;
        }
        let key = flag.into_string().map_err(|_| invalid())?;
        let val = args
            .next()
            .and_then(|s| s.into_string().ok())
            .filter(|s| {
                !s.starts_with("--")
                    && !s.trim().is_empty()
                    && s.len() <= 1024
                    && !s.chars().any(char::is_control)
            })
            .ok_or_else(invalid)?;
        if opts.insert(key, val).is_some() {
            return Err(invalid());
        }
    }
    if let Some(dir) = import {
        let root = root(&mut opts);
        if command.is_some() || !opts.is_empty() {
            return Err(invalid());
        }
        return crate::prompt::tune::import_results(&root, &dir);
    }
    if op == "failures" && command.is_none() {
        let root = root(&mut opts);
        let ledger = opts.remove("--ledger").map(PathBuf::from);
        if !opts.is_empty() {
            return Err(invalid());
        }
        return failures::read(&root, ledger.as_deref(), json);
    }
    let root = root(&mut opts);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    if op == "report" && json && opts.is_empty() && command.is_none() {
        return report::read(&root, now.as_secs());
    }
    if op == "verify" && command.is_none() && opts.len() == 1 {
        let name = opts.remove("--suite").ok_or_else(invalid)?;
        let suite = suite(&name).ok_or_else(invalid)?;
        let dir = std::env::temp_dir().join(format!(
            "aeon-verify-{}-{}",
            now.as_nanos(),
            std::process::id()
        ));
        fs::create_dir_all(&dir)?;
        let _cleanup = Scratch(&dir);
        return verify(&suite, &dir, success);
    }
    if op == "schedule" && json && command.is_none() && opts.len() == 1 {
        let path = opts.remove("--roster").ok_or_else(invalid)?;
        let roster = serde_json::from_str(&bounded(Path::new(&path))?)?;
        return plan_schedule(
            &roster,
            &report::read(&root, now.as_secs())?,
            now.as_secs(),
            root.join("STOP").try_exists()?,
        );
    }
    let provider = opts
        .remove("--provider")
        .unwrap_or_else(|| "unknown".into());
    let agent = opts.remove("--agent").ok_or_else(invalid)?;
    let model = opts.remove("--model").unwrap_or_else(|| "unknown".into());
    let trials = opts
        .remove("--trials")
        .unwrap_or_else(|| "3".into())
        .parse::<usize>()
        .map_err(|_| invalid())?;
    let suite_name = opts.remove("--suite").unwrap_or_else(|| "core".into());
    let template = opts.remove("--template");
    let effort = opts.remove("--effort");
    if let Some(e) = &effort
        && (!crate::prompt::effort::EFFORTS.contains(&e.as_str()) || !supports_effort(&agent))
    {
        return Err(invalid());
    }
    let resume = match opts.remove("--resume") {
        Some(dir) => {
            let doc: Value = serde_json::from_str(&bounded(&Path::new(&dir).join("result.json"))?)?;
            Some(doc)
        }
        None => None,
    };
    let price = match opts.remove("--price") {
        Some(p) => Some(parse_price(&p).ok_or_else(invalid)?),
        None => None,
    };
    let pace = match opts.remove("--pace") {
        Some(p) => Some(
            p.parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && *n > 0.0)
                .ok_or_else(invalid)?,
        ),
        None => None,
    };
    let settings = opts.remove("--model-settings").map(PathBuf::from);
    let max_usd = match opts.remove("--max-usd") {
        Some(p) => Some(
            p.parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && *n >= 0.0)
                .ok_or_else(invalid)?,
        ),
        None => None,
    };
    let context = match opts.remove("--context") {
        Some(c) => Some(
            crate::prompt::context::Setting::parse(&c)
                .filter(|s| s.fits(&agent))
                .ok_or_else(invalid)?,
        ),
        None => None,
    };
    let first_trial = match opts.remove("--trial-index") {
        Some(t) => t
            .parse::<usize>()
            .ok()
            .filter(|t| (1..=10).contains(t) && context.is_some())
            .ok_or_else(invalid)?,
        None => 1,
    };
    let timeout = opts
        .remove("--timeout")
        .map_or(Ok(TASK_TIMEOUT_S), |s| s.parse::<u64>())
        .map_err(|_| invalid())?;
    if op != "run"
        || json
        || !(1..=10).contains(&trials)
        || !(1..=7200).contains(&timeout)
        || !opts.is_empty()
    {
        return Err(invalid());
    }
    let mut suite = suite(&suite_name).ok_or_else(invalid)?;
    // A context sweep runs one trial per call (the trial loop outside).
    if suite_name.starts_with("calibration") && trials < CALIBRATION_TRIALS && context.is_none() {
        return Err(invalid());
    }
    if let Some((setting, _)) = prompt_sweep {
        suite["template"] = json!(setting.id());
    } else if let Some(t) = template {
        if role(&suite)? != "coder" {
            return Err(invalid());
        }
        let tier = crate::prompt::ab::template_by_id(&t)
            .ok_or_else(invalid)?
            .tier;
        // T2/T3 inline a visible test: only suites whose tasks carry an example.
        if tier != crate::prompt::tiers::Tier::T1
            && suite["tasks"]
                .as_array()
                .is_none_or(|ts| ts.iter().any(|t| !t["example"].is_string()))
        {
            return Err(invalid());
        }
        suite["template"] = json!(t);
    }
    // Without `-- COMMAND` the agent's own CLI runs, so it must be one we can
    // launch headless, with the model passed to it.
    if command.is_none()
        && agent_launch(&agent, &model, &Launch::probe(Duration::from_secs(timeout))).is_none()
    {
        return Err(invalid());
    }
    // A real agent CLI runs: the browser guard must be in place first.
    if command.is_none() {
        run::check_noop_browser(run::noop_browser())?;
    }
    let cfg = Config {
        prompt_sweep,
        effort,
        resume,
        tuning,
        root,
        agent,
        model,
        provider,
        trials,
        program: command,
        args: args.collect(),
        timeout: Duration::from_secs(timeout),
        price,
        pace,
        settings,
        max_usd,
        context,
        first_trial,
    };
    batch(
        &cfg,
        &suite,
        now,
        |req, cwd| run::execute_in(req, &mut Adapter(cwd), cwd),
        |logs, task, code| {
            if !grade(logs, task, code, success)? {
                return Ok(false);
            }
            // A pass the agent's own visible test fails is void, not a pass.
            if !visible_test(logs, task, code, success)? {
                return Err(io::Error::other(format!(
                    "{TEST_CMD_VOID}: the hidden checks pass but the visible test command fails"
                )));
            }
            Ok(true)
        },
    )
}

/// `aeon bench verify --suite S` (local compilers only, no model): every
/// task's snapshot must fail its hidden checks and its visible example, and
/// every answer must pass both. `ok` is true only when all four hold for
/// every coding task. For testers the reference tests must catch the
/// mutation, and for reviewers only the reference findings should pass.
pub fn verify(
    suite: &Value,
    dir: &Path,
    mut run: impl FnMut(&mut Command, &Path) -> io::Result<bool>,
) -> io::Result<Value> {
    let mut rows = vec![];
    let mut ok = true;
    let role = suite_role(suite)?;
    for (i, task) in suite["tasks"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .enumerate()
    {
        let name = task["id"].as_str().ok_or_else(invalid)?;
        if role == "tester" {
            tester::prompt(task)?;
            let logs = dir.join(i.to_string());
            fs::create_dir_all(&logs)?;
            let answer = task["answer"].as_str().ok_or_else(invalid)?;
            let caught = tester::grade(&logs, task, answer, &mut run)?;
            ok &= caught;
            rows.push(json!({"task":name, "role":role, "caught":caught}));
            continue;
        }
        if reviewer::supports(role) {
            reviewer::prompt(role, task)?;
            let blank = reviewer::grade(task, "")?;
            let answer = reviewer::grade(task, &task["defects"].to_string())?;
            ok &= !reviewer::passes(&blank) && reviewer::passes(&answer);
            rows.push(json!({"task":name, "role":role, "snapshot":blank, "answer":answer}));
            continue;
        }
        let mut sides = vec![];
        for (side, key) in [("snapshot", "snapshot"), ("answer", "answer")] {
            let code = task[key].as_str().ok_or_else(invalid)?;
            let logs = dir.join(format!("{i}-{side}"));
            fs::create_dir_all(&logs)?;
            // Multi-file tasks: the snapshot's files, the answer's over them.
            let mut current: serde_json::Map<String, Value> = extra_files(task)
                .into_iter()
                .map(|(n, c)| (n, json!(c)))
                .collect();
            if side == "answer" {
                for (n, c) in task["answer_files"].as_object().into_iter().flatten() {
                    current.insert(n.clone(), c.clone());
                }
            }
            let mut task = task.clone();
            task["current_files"] = Value::Object(current.clone());
            let task = &task;
            let checks = grade(&logs, task, code, &mut run)?;
            let example = match example_test(task) {
                Some((file, text)) => {
                    let ex = logs.join("example");
                    fs::create_dir_all(&ex)?;
                    fs::write(ex.join(solution(task)?), code)?;
                    for (n, c) in &current {
                        if is_plain_name(task, n) {
                            fs::write(ex.join(n), c.as_str().unwrap_or_default())?;
                        }
                    }
                    fs::write(ex.join(file), text)?;
                    // The agent's own test command, through the same shell.
                    let (name, body) = test_script(solution(task)?).ok_or_else(invalid)?;
                    let script = logs.join(name);
                    fs::write(&script, body)?;
                    Some(run_test_script(&script, &ex, &mut run)?)
                }
                None => None,
            };
            let want = side == "answer";
            // An answer saved with CRLF line endings grades the same.
            let crlf = if want {
                let crlf_logs = dir.join(format!("{i}-answer-crlf"));
                fs::create_dir_all(&crlf_logs)?;
                Some(grade(
                    &crlf_logs,
                    task,
                    &code.replace('\n', "\r\n"),
                    &mut run,
                )?)
            } else {
                None
            };
            ok &= checks == want && example.is_none_or(|e| e == want) && crlf.is_none_or(|c| c);
            sides.push(json!({"checks": checks, "example": example, "crlf": crlf}));
        }
        rows.push(json!({"task": name, "role":role, "snapshot": sides[0], "answer": sides[1]}));
    }
    Ok(
        json!({"suite": suite["suite"], "role":role, "version": suite["version"],
              "hash": suite_hash(suite), "ok": ok, "tasks": rows}),
    )
}

/// A suite's content hash (FNV-1a 64 of its JSON text), for recording which
/// suite a result came from and which suites were verified.
pub fn suite_hash(suite: &Value) -> String {
    format!("{:016x}", fnv1a(crate::canonical::text(suite).as_bytes()))
}

/// FNV-1a, 64 bit.
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// A shipped core, role or calibration suite by name.
pub fn suite(name: &str) -> Option<Value> {
    let text = match name {
        "core" => include_str!("../bench/core.json"),
        "role-reviewer" => include_str!("../bench/role-reviewer.json"),
        "role-tester" => include_str!("../bench/role-tester.json"),
        "role-docs" => include_str!("../bench/role-docs.json"),
        "calibration" => include_str!("../bench/calibration.json"),
        "calibration-rust" => include_str!("../bench/calibration-rust.json"),
        "calibration-t3-py" => include_str!("../bench/calibration-t3-py.json"),
        "calibration-t2" => include_str!("../bench/calibration-t2.json"),
        "calibration-t1" => include_str!("../bench/calibration-t1.json"),
        _ => return None,
    };
    serde_json::from_str(text).ok()
}

/// The suites `aeon tune` calibrates on: the T3 set.
pub const CALIBRATION_SUITES: &[&str] = &["calibration-rust", "calibration-t3-py"];

/// Each tier's own calibration set (an agent is placed at a tier only on
/// that tier's set). T3: small one-function tasks, 80% Rust. The T2 set
/// (one-file tasks in a 150-300 line Rust module, plus shell/CLI tasks)
/// and the T1 set (small 3-5 file crates) are not written yet: until they
/// are, calibration cannot place any agent above T3.
pub fn tier_suites(tier: crate::prompt::tiers::Tier) -> &'static [&'static str] {
    use crate::prompt::tiers::Tier;
    match tier {
        Tier::T3 => CALIBRATION_SUITES,
        Tier::T2 => &["calibration-t2"],
        Tier::T1 => &["calibration-t1"],
    }
}

/// Suites checked with `aeon bench verify` (every snapshot fails its
/// checks and example, every answer passes both), by content hash. A
/// calibration suite not listed here at its current hash is refused.
pub const VERIFIED_SUITES: &[(&str, &str)] = &[
    ("role-reviewer", "25e32aa42d8e3c6d"),
    ("role-tester", "b2a66e283be6102a"),
    ("role-docs", "18e2bd59d9120260"),
    ("calibration-rust", "66e543c5b8321d04"),
    ("calibration-t3-py", "dc500f54c10ec220"),
    ("calibration-t2", "9eb60e9c046b6544"),
    ("calibration-t1", "2d30b52a0d9b8b63"),
];

/// Refuse a calibration suite whose content was not verified.
pub fn check_verified(name: &str) -> io::Result<()> {
    let s = suite(name).ok_or_else(invalid)?;
    let hash = suite_hash(&s);
    if VERIFIED_SUITES.contains(&(name, hash.as_str())) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "suite {name} at hash {hash} has no recorded `aeon bench verify`; verify it and record the hash in VERIFIED_SUITES"
            ),
        ))
    }
}

/// A task's brief: what the compiler's templates are filled from.
pub fn brief(task: &Value, file: &str) -> Option<String> {
    let names: Vec<String> = extra_files(task).into_iter().map(|(n, _)| n).collect();
    let edit = if names.is_empty() {
        format!("Edit only {file}.")
    } else {
        format!(
            "The crate is {file} with its modules {}; edit only these files and add none.",
            names.join(", ")
        )
    };
    Some(format!(
        "{} {edit} Use the standard library only. Leave the interface unchanged.",
        task["task"].as_str()?
    ))
}

/// The visible test a task's `example` becomes (name, contents), if any.
pub fn example_test(task: &Value) -> Option<(&'static str, String)> {
    let ex = task["example"].as_str()?;
    match task["language"].as_str()? {
        "python" => Some((
            "test_solution.py",
            format!("from solution import {}\n{ex}\n", task["id"].as_str()?),
        )),
        "shell" => Some((
            "test_solution.sh",
            format!("source ./solution.sh || exit 1\n{ex}\n"),
        )),
        "rust" => Some((
            "test_solution.rs",
            format!("include!(\"solution.rs\");\nfn main() {{\n    {ex}\n}}\n"),
        )),
        _ => None,
    }
}

/// The attempt prompt, compiled by the A1-PROMPT compiler with the real
/// template (`template`, else T1-v1) from the files in `work` (the snapshot
/// and, if the task has one, its visible test). Hidden checks and the answer
/// are never read.
pub fn attempt_prompt(
    task: &Value,
    file: &str,
    template: Option<&str>,
    work: &Path,
) -> io::Result<String> {
    use crate::prompt::{compile, tags, tiers::Tier};
    match role(task)? {
        role if reviewer::supports(role) => return reviewer::prompt(role, task),
        "tester" => return tester::prompt(task),
        _ => {}
    }
    let tier = template
        .and_then(crate::prompt::ab::tier_of_id)
        .unwrap_or(Tier::T1);
    let brief = brief(task, file).ok_or_else(invalid)?;
    let mut files = vec![file.to_owned()];
    files.extend(extra_files(task).into_iter().map(|(n, _)| n));
    let row = json!({"files": files, "test": example_test(task).map(|(n, _)| n)});
    let tags = tags::Tags {
        kind: match task["skill"].as_str() {
            Some(k) if tags::KINDS.contains(&k) => k.to_owned(),
            _ => "fix".to_owned(),
        },
        scope: tags::Scope::Function,
        context: "self-contained".into(),
        checkable: "new-test".into(),
        inferred: false,
    };
    let name = task["id"].as_str().ok_or_else(invalid)?;
    let doc = compile::compile(&compile::Request {
        task: name,
        row: &row,
        brief: &brief,
        tags: &tags,
        tier,
        level: None,
        repo: Some(work),
        template: template.or(Some(DEFAULT_TEMPLATE)),
    })
    .map_err(|refusal| io::Error::other(format!("prompt compiler refused {name}: {refusal}")))?;
    doc["prompt"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(invalid)
}

// Reference code independent of the measured tasks. Only the public
// snapshots of other crates, never their examples, checks or answers.
static REFERENCE: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    let mut context = String::from("\n\nOther modules (read only)\n");
    for name in ["calibration-t1", "calibration-t2"] {
        let s = suite(name).unwrap();
        for t in s["tasks"].as_array().unwrap() {
            let id = t["id"].as_str().unwrap();
            context.push_str(&format!(
                "\n{id}/{}\n{}\n",
                solution(t).unwrap(),
                t["snapshot"].as_str().unwrap()
            ));
            for (file, src) in extra_files(t) {
                context.push_str(&format!("\n{id}/{file}\n{src}\n"));
            }
        }
    }
    context
});

pub(crate) fn reference_hash() -> String {
    format!("{:016x}", fnv1a(REFERENCE.as_bytes()))
}

/// Only public inputs enter the prompt. Non-coders get a visible check
/// of their submission contract, never the hidden reference submission.
pub(crate) fn sweep_prompt(
    task: &Value,
    setting: crate::prompt::sweep::Setting,
    window: usize,
) -> io::Result<String> {
    let schema = r#"import json
rows = json.load(open("findings.json"))
assert isinstance(rows, list)
assert all(isinstance(r["file"], str) and isinstance(r["kind"], str) and isinstance(r["line"], int) and r["line"] > 0 for r in rows)"#;
    let (brief, test, context) = match role(task)? {
        r if reviewer::supports(r) => {
            (reviewer::prompt(r, task)?, schema.to_owned(), String::new())
        }
        "tester" => (
            tester::prompt(task)?,
            test_script(tester::FILE).ok_or_else(invalid)?.1,
            String::new(),
        ),
        _ => {
            let file = solution(task)?;
            let (name, text) = example_test(task).ok_or_else(invalid)?;
            let source = task["snapshot"].as_str().ok_or_else(invalid)?;
            (
                brief(task, file).ok_or_else(invalid)?,
                format!("{name}\n{text}"),
                format!("{file}\n{source}"),
            )
        }
    };
    let mut prompt = setting.render(&brief, Some(&test), &context, window)?;
    // Prefer code at ~3 bytes/token. Near the byte ceiling, reserve room
    // for denser context to approach the requested number of tokens.
    let code_budget = setting
        .size
        .saturating_mul(3)
        .min(window.saturating_sub(setting.size).saturating_mul(3) / 2);
    let end = REFERENCE.floor_char_boundary(
        code_budget
            .saturating_sub(prompt.len())
            .min(REFERENCE.len()),
    );
    prompt.push_str(&REFERENCE[..end]);
    // Top up with reproducible CI history. Single digits separated
    // by spaces approximate one token per byte on byte-level tokenizers.
    // All cells use the same seed, independent of grading.
    let header = "\n\nUnrelated CI history (exit codes, one build per row)\n";
    let room = window.saturating_sub(prompt.len());
    let wanted = setting.size.saturating_sub(prompt.len().div_ceil(3));
    if wanted.min(room) > header.len() {
        prompt.push_str(header);
        let mut state = 17u32;
        for i in 0..(wanted - header.len() / 3).min(room - header.len()) / 2 {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            prompt.push(if state >> 30 == 0 { '1' } else { '0' });
            prompt.push(if i % 32 == 31 { '\n' } else { ' ' });
        }
    }
    Ok(prompt)
}

/// What one headless launch needs to know.
pub struct Launch<'a> {
    pub prompt: &'a str,
    pub prompt_file: &'a Path,
    pub work: &'a Path,
    pub logs: &'a Path,
    pub file: &'a str,
    pub timeout: Duration,
    /// An aider model settings file (tools/aider-<slug>.model.settings.yml).
    pub settings: Option<&'a Path>,
    /// A multi-file task's other source files (names in `work`). Outside a
    /// context sweep they are in the chat, as dispatch passes its files:
    /// aider edits only the files it was given.
    pub extra: &'a [String],
    /// A context-sweep setting with the task's neighbour files and its
    /// visible test (file names in `work`).
    pub context: Option<(
        &'a crate::prompt::context::Setting,
        &'a [String],
        Option<&'a str>,
    )>,
}

impl Launch<'static> {
    fn probe(timeout: Duration) -> Self {
        Launch {
            prompt: "",
            prompt_file: Path::new("prompt.md"),
            work: Path::new("."),
            logs: Path::new("."),
            file: "solution.py",
            timeout,
            settings: None,
            extra: &[],
            context: None,
        }
    }
}

/// An agent CLI's non-interactive command line: the program (its dispatch
/// script's `*_BIN` override, else the name on PATH) and the same headless
/// flags planning's tools/dispatch-*.sh pass, with the model. None for an
/// agent with no known headless mode or no model to pass.
pub fn agent_launch(agent: &str, model: &str, l: &Launch) -> Option<(OsString, Vec<OsString>)> {
    launch_args(agent, model, l, true)
}

fn launch_args(
    agent: &str,
    model: &str,
    l: &Launch,
    auto_test: bool,
) -> Option<(OsString, Vec<OsString>)> {
    let known = !model.is_empty() && model != "unknown";
    let path = |p: &Path| p.as_os_str().to_owned();
    let (bin, default, args): (&str, &str, Vec<OsString>) = match agent {
        // dispatch-codex.sh: `codex exec -m M -s workspace-write -C DIR`; the
        // scratch folder is no git repo, hence --skip-git-repo-check.
        "Codex" if known => (
            "CODEX_BIN",
            "codex",
            [
                vec![OsString::from("exec")],
                l.context.map(|c| c.0.codex_args()).unwrap_or_default(),
            ]
            .concat()
            .into_iter()
            .chain([
                "-m".into(),
                model.into(),
                "-s".into(),
                "workspace-write".into(),
                "--skip-git-repo-check".into(),
                "-C".into(),
                path(l.work),
                l.prompt.into(),
            ])
            .collect(),
        ),
        // dispatch-grok.sh: --prompt-file runs one prompt and exits (no TUI).
        "Grok" if known => (
            "GROK_BIN",
            "grok",
            [
                "-m",
                model,
                "--prompt-file",
                &l.prompt_file.to_string_lossy(),
                "--cwd",
                &l.work.to_string_lossy(),
                "--permission-mode",
                "acceptEdits",
                "--allow",
                "Write",
                "--allow",
                "Edit",
                // Every agent may run the visible test, as dispatch-grok.sh allows.
                "--allow",
                "Bash(python:*)",
                "--allow",
                "Bash(rustc:*)",
                "--allow",
                "Bash(cargo:*)",
                "--allow",
                "Bash(bash:*)",
                "--no-memory",
            ]
            .iter()
            .map(OsString::from)
            .collect(),
        ),
        // dispatch-gemini-ag.sh: -p with accept-edits, sandbox and a print timeout.
        "Gemini-AG" => {
            let mut a: Vec<OsString> = vec![];
            if known {
                a.extend(["--model".into(), model.into()]);
            }
            for s in [
                "--mode".to_owned(),
                "accept-edits".into(),
                "--sandbox".into(),
                "--add-dir".into(),
                l.work.to_string_lossy().into_owned(),
                "--add-dir".into(),
                l.logs.to_string_lossy().into_owned(),
                "--print-timeout".into(),
                format!("{}s", l.timeout.as_secs() + 60),
                "-p".into(),
                format!(
                    "Follow the task in this file exactly: {}",
                    l.prompt_file.display()
                ),
            ] {
                a.push(s.into());
            }
            ("AGY_BIN", "agy", a)
        }
        // dispatch-deepseek.sh / dispatch-openrouter.sh: aider with a message
        // file and --yes-always; --no-git since the scratch folder has none.
        a if a.ends_with("-OR") && known => {
            let mut v: Vec<OsString> = vec![
                "--model".into(),
                model.into(),
                "--message-file".into(),
                path(l.prompt_file),
                l.file.into(),
            ];
            let git = l.context.is_some_and(|c| c.0.needs_git());
            for f in [
                "--yes-always",
                // A sweep's map setting runs in a scratch git repo: aider maps
                // only a repository's files.
                if git { "--no-gitignore" } else { "--no-git" },
                "--no-gitignore",
                "--no-auto-commits",
                "--no-dirty-commits",
                "--no-suggest-shell-commands",
                "--no-detect-urls",
                "--no-check-update",
                "--no-show-release-notes",
                "--analytics-disable",
                "--no-show-model-warnings",
                "--no-pretty",
                "--no-stream",
                "--line-endings",
                "lf",
            ] {
                v.push(f.into());
            }
            // The same right as the others: run the visible test after edits.
            if auto_test && test_script(l.file).is_some() {
                let script = l.logs.join(test_script(l.file)?.0);
                v.extend([
                    "--auto-test".into(),
                    "--test-cmd".into(),
                    test_command(&script).into(),
                ]);
            }
            // Same edit setup as dispatch-openrouter.sh: the model's settings
            // (edit format, repo map, provider routing).
            if let Some(f) = l.settings {
                v.extend(["--model-settings-file".into(), path(f)]);
            }
            match l.context {
                Some((c, extras, example)) => v.extend(c.aider_args(extras, example)),
                // `--file`, not positional: aider's FILE list is one
                // positional group, already given the solution file.
                None => {
                    for f in l.extra {
                        v.extend(["--file".into(), f.into()]);
                    }
                }
            }
            v.extend([
                "--input-history-file".into(),
                path(&l.logs.join("aider.input.history")),
                "--chat-history-file".into(),
                path(&l.logs.join("aider.chat.md")),
            ]);
            ("AIDER_BIN", "aider", v)
        }
        _ => return None,
    };
    let program = std::env::var_os(bin)
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| default.into());
    Some((program, args))
}

/// What a preflight may look at: no model call, nothing that can open a
/// browser. `home` is the user's home folder; `env` and `on_path` are
/// lookups so tests need no real environment.
pub struct Probe<'a> {
    pub home: &'a Path,
    pub env: &'a dyn Fn(&str) -> Option<String>,
    pub on_path: &'a dyn Fn(&str) -> bool,
}

/// The preflight of one agent before attempt 1: its CLI is found, its login
/// (or API key) is present, and the compilers the visible test and grader
/// need exist. Err names what is missing.
pub fn preflight(agent: &str, model: &str, p: &Probe) -> Result<(), String> {
    let l = Launch::probe(Duration::from_secs(60));
    let (program, _) = agent_launch(agent, model, &l)
        .ok_or_else(|| format!("{agent} has no headless launch for model {model}"))?;
    let prog = program.to_string_lossy().into_owned();
    if !(Path::new(&prog).is_file() || (p.on_path)(&prog)) {
        return Err(format!("{agent}: {prog} not found"));
    }
    let login = match agent {
        "Codex" => p.home.join(".codex/auth.json").is_file(),
        "Grok" => p.home.join(".grok/auth.json").is_file(),
        "Gemini-AG" => {
            p.home.join(".gemini/google_accounts.json").is_file()
                || p.home.join(".gemini/oauth_creds.json").is_file()
        }
        a if a.ends_with("-OR") => (p.env)("OPENROUTER_API_KEY").is_some_and(|k| !k.is_empty()),
        _ => false,
    };
    if !login {
        return Err(format!(
            "{agent}: no login or API key found; a logged-out CLI may open a browser to log in, so nothing is launched"
        ));
    }
    for tool in [if cfg!(windows) { "python" } else { "python3" }, "rustc"] {
        if !(p.on_path)(tool) {
            return Err(format!(
                "{tool} not found (the visible test and the grader need it)"
            ));
        }
    }
    Ok(())
}

/// Whether `name` is an executable on PATH.
pub fn on_path(name: &str) -> bool {
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT".into())
            .split(';')
            .map(str::to_lowercase)
            .collect()
    } else {
        vec![String::new()]
    };
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|d| {
            d.join(name).is_file() || exts.iter().any(|e| d.join(format!("{name}{e}")).is_file())
        })
    })
}

/// The bash every shell check and visible test runs under, by absolute
/// path on Windows: a bare `bash` there resolves to System32's WSL bash,
/// which fails CRLF scripts and sees another file system.
pub fn bash_program() -> &'static str {
    if cfg!(windows) {
        r"C:\Program Files\Git\bin\bash.exe"
    } else {
        "bash"
    }
}

/// The visible test as a script (file name, text), run in the work folder.
/// One script through one fixed shell ([`test_command`]), whatever shell
/// the agent's CLI would pick (aider uses PowerShell under a PowerShell
/// ancestor, where `&&` fails in 5.1).
pub fn test_script(file: &str) -> Option<(&'static str, String)> {
    let name = if cfg!(windows) { "test.cmd" } else { "test.sh" };
    let body = match file {
        "solution.py" => if cfg!(windows) {
            "python test_solution.py"
        } else {
            "python3 test_solution.py"
        }
        .to_owned(),
        "solution.sh" => format!("\"{}\" --noprofile --norc test_solution.sh", bash_program()),
        tester::FILE => if cfg!(windows) {
            r"rustc --edition=2024 --test -Funsafe-code test_solution.rs -o test_solution.exe && .\test_solution.exe"
        } else {
            "rustc --edition=2024 --test -Funsafe-code test_solution.rs -o test_solution && ./test_solution"
        }
        .to_owned(),
        "solution.rs" => if cfg!(windows) {
            r"rustc --edition=2024 test_solution.rs -o test_solution.exe && .\test_solution.exe"
        } else {
            "rustc --edition=2024 test_solution.rs -o test_solution && ./test_solution"
        }
        .to_owned(),
        _ => return None,
    };
    Some((
        name,
        if cfg!(windows) {
            format!("@echo off\r\n{body}\r\n")
        } else {
            format!("set -e\n{body}\n")
        },
    ))
}

/// The command line that runs a [`test_script`] at `script` in the current
/// folder: `cmd /c "script"` on Windows, `sh 'script'` elsewhere.
pub fn test_command(script: &Path) -> String {
    if cfg!(windows) {
        format!("cmd /c \"{}\"", script.display())
    } else {
        format!("sh '{}'", script.display())
    }
}

/// The shell a [`test_command`] runs under, for the harness fingerprint.
pub const TEST_SHELL: &str = if cfg!(windows) { "cmd /c" } else { "sh" };

/// Run a [`test_script`] in `dir` through the same shell path as the agent.
fn run_test_script(
    script: &Path,
    dir: &Path,
    run: &mut impl FnMut(&mut Command, &Path) -> io::Result<bool>,
) -> io::Result<bool> {
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.arg("/c").arg(script);
        c
    } else {
        let mut c = Command::new("sh");
        c.arg(script);
        c
    };
    run(cmd.stdout(Stdio::null()), dir)
}

/// Output that means the provider, not the model, failed the attempt:
/// rate limits, quota or credit, auth and login, server and connection
/// errors (lower-cased substrings).
pub const PROVIDER_ERRORS: &[&str] = &[
    "ratelimiterror",
    "rate limit",
    "rate_limit",
    "too many requests",
    "quota",
    "insufficient credits",
    "insufficient_quota",
    "payment required",
    "unauthorized",
    "authenticationerror",
    "invalid api key",
    "not logged in",
    "please log in",
    "login required",
    "serviceunavailable",
    "internal server error",
    "overloaded",
    "apiconnectionerror",
    "connection error",
    "connection refused",
];

/// Consecutive provider errors that end a pass.
pub const PROVIDER_ABORT: usize = 3;

/// Whether a log text reads as a provider error: only on lines that are
/// error reports (litellm, HTTP status, an exception or `error:` line),
/// never on a bare word such as "quota" in the model's own output.
pub fn provider_error_text(text: &str) -> bool {
    text.lines().any(|l| {
        let t = l.to_lowercase();
        [
            "litellm",
            "error code",
            "status code",
            "http",
            "exception",
            "error:",
            "\"error\"",
        ]
        .iter()
        .any(|m| t.contains(m))
            && provider_error_line(&t)
    })
}

fn provider_error_line(t: &str) -> bool {
    // Bare status numbers only beside a status word, never alone.
    let code = ["401", "402", "403", "429", "500", "502", "503", "529"]
        .iter()
        .any(|c| {
            [
                "error code: ",
                "status code: ",
                "status code ",
                "status: ",
                "http ",
                "\"code\": ",
                "\"code\":",
            ]
            .iter()
            .any(|w| t.contains(&format!("{w}{c}")))
        });
    code || PROVIDER_ERRORS.iter().any(|p| t.contains(p))
}

/// Why an attempt is the harness's fault, not the model's: the CLI did not
/// start (`launch`), opened a terminal UI (`tui`), the provider refused it
/// (`provider`: the solution is unchanged and the output reads as a rate
/// limit, quota, auth or server error), or timed out or stalled without
/// any output (`timeout`). Such attempts are not graded or counted.
pub fn harness_error(out: &RunOutcome, logs: &Path, unchanged: bool) -> Option<&'static str> {
    if out.spawn_failed {
        return Some("launch");
    }
    if out.browser {
        return Some("browser");
    }
    if unchanged
        && ["stdout.log", "stderr.log"].iter().any(|f| {
            let mut buf = Vec::new();
            fs::File::open(logs.join(f))
                .and_then(|f| f.take(1 << 20).read_to_end(&mut buf))
                .is_ok()
                && provider_error_text(&String::from_utf8_lossy(&buf))
        })
    {
        return Some("provider");
    }
    let tui = out.tui
        || ["stdout.log", "stderr.log"].iter().any(|f| {
            let mut buf = Vec::new();
            fs::File::open(logs.join(f))
                .and_then(|f| f.take(1 << 20).read_to_end(&mut buf))
                .is_ok()
                && run::opens_tui(&buf)
        });
    if tui {
        return Some("tui");
    }
    if (out.timed_out || out.stalled) && out.first_output_ms.is_none() {
        return Some("timeout");
    }
    // The CLI itself failed: a non-zero exit, or a crash with no edit made.
    if !(out.timed_out || out.stalled || out.stopped)
        && (out.exit_code != 0
            || (unchanged
                && ["stdout.log", "stderr.log"].iter().any(|f| {
                    let mut buf = Vec::new();
                    fs::File::open(logs.join(f))
                        .and_then(|f| f.take(1 << 20).read_to_end(&mut buf))
                        .is_ok()
                        && String::from_utf8_lossy(&buf)
                            .contains("Traceback (most recent call last)")
                })))
    {
        return Some("cli");
    }
    None
}

/// The share of `--max-usd` from which the log warns.
const NEAR_CAP: f64 = 0.8;

fn yes_no(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

/// A program's own name: its folder may name the user.
fn file_name(program: &OsStr) -> String {
    Path::new(program)
        .file_name()
        .unwrap_or(program)
        .to_string_lossy()
        .into_owned()
}

/// The time a pass paces its starts and measures its attempts by.
trait Time {
    /// Time since a fixed moment; never goes back.
    fn now(&self) -> Duration;
    fn sleep(&self, wait: Duration);
}

/// The machine's monotonic time.
struct Monotonic(Instant);

impl Time for Monotonic {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
    fn sleep(&self, wait: Duration) {
        std::thread::sleep(wait);
    }
}

fn batch(
    cfg: &Config,
    suite: &Value,
    now: Duration,
    launch: impl FnMut(RunRequest, &Path) -> io::Result<RunOutcome>,
    check: impl FnMut(&Path, &Value, &str) -> io::Result<bool>,
) -> io::Result<Value> {
    let time = Monotonic(Instant::now());
    batch_timed(cfg, suite, now, &time, launch, check)
}

/// `batch` by the given time; its log says how the pass ended.
fn batch_timed(
    cfg: &Config,
    suite: &Value,
    now: Duration,
    time: &dyn Time,
    launch: impl FnMut(RunRequest, &Path) -> io::Result<RunOutcome>,
    check: impl FnMut(&Path, &Value, &str) -> io::Result<bool>,
) -> io::Result<Value> {
    log::pass(&cfg.agent, &cfg.model, cfg.effort.as_deref());
    let began = time.now();
    let done = attempts(cfg, suite, now, time, launch, check);
    log::pass_again();
    match &done {
        Err(e) => log::say(Level::Error, "aborted", || e.to_string()),
        Ok(d) if d["partial"] == true => log::say(Level::Error, "aborted", || {
            d["reason"].as_str().unwrap_or_default().into()
        }),
        Ok(d) => log::say(Level::Info, "end", || {
            totals(d, time.now().saturating_sub(began))
        }),
    }
    done
}

/// What a finished pass came to, for its log.
fn totals(doc: &Value, took: Duration) -> String {
    let all: Vec<&Value> = doc["attempts"].as_array().into_iter().flatten().collect();
    let count = |f: &dyn Fn(&Value) -> bool| all.iter().filter(|a| f(a)).count();
    let lost = count(&|a| !a["harness"].is_null());
    let passed = count(&|a| a["harness"].is_null() && a["pass"] == true);
    // Not `sum()`: over nothing that is -0.
    let usd = all
        .iter()
        .filter_map(|a| a["usd"].as_f64())
        .fold(0.0, |sum, usd| sum + usd);
    format!(
        "{passed} passed, {} failed, {lost} lost, {}, ${usd:.4}, {} of unknown cost",
        all.len() - passed - lost,
        seconds(took),
        count(&|a| a["usd"].is_null()),
    )
}

fn seconds(t: Duration) -> String {
    format!("{:.1} s", t.as_secs_f64())
}

/// Why the harness lost an attempt, in words.
fn lost(harness: &str, out: &RunOutcome) -> String {
    match harness {
        "stopped" => "stopped from outside".into(),
        "launch" => "the program did not start".into(),
        "browser" => "a browser or URL opener started".into(),
        "provider" => "the provider refused: rate limit, quota, sign-in or server error".into(),
        "tui" => "the program opened its interactive screen".into(),
        "timeout" => "no output before the time limit".into(),
        "test_cmd" => "the hidden checks pass but the visible test command fails".into(),
        "grader" => "the grader failed, see grader.error".into(),
        _ => format!("the program failed with exit code {}", out.exit_code),
    }
}

/// The attempts of a pass, one after another.
fn attempts(
    cfg: &Config,
    suite: &Value,
    now: Duration,
    time: &dyn Time,
    mut launch: impl FnMut(RunRequest, &Path) -> io::Result<RunOutcome>,
    mut check: impl FnMut(&Path, &Value, &str) -> io::Result<bool>,
) -> io::Result<Value> {
    let role = suite_role(suite)?;
    let reviewing = reviewer::supports(role);
    let testing = role == "tester";
    let id = format!("bench-{}-{}", now.as_nanos(), std::process::id());
    fs::create_dir_all(&cfg.root)?;
    let dir = std::env::current_dir()?.join(&cfg.root).join(&id);
    let mut attempts = vec![];
    let mut provider_run = 0usize;
    let fingerprint = harness_fingerprint(cfg)?;
    let mut last_start: Option<Duration> = None;
    let mut header = json!({
        "suite": suite["suite"],
        "role": role,
        "suite_hash": suite_hash(suite),
        "version": suite["version"],
        "template": suite["template"].as_str().unwrap_or(DEFAULT_TEMPLATE),
        "agent": cfg.agent,
        "model": cfg.model,
        "provider":cfg.provider,
        "timestamp": now.as_secs(),
        "trials": cfg.trials,
        "timeout_s": cfg.timeout.as_secs(),
        "effort": cfg.effort,
        "harness": fingerprint,
    });
    header["fingerprint"] = split_fingerprint(&header);
    let result = |attempts: &Vec<Value>, error: Option<&str>| -> io::Result<Value> {
        let mut result = header.clone();
        result["partial"] = json!(error.is_some());
        result["reason"] = json!(error);
        result["error"] = json!(error);
        result["attempts"] = json!(attempts);
        if reviewing {
            result["review"] = reviewer::summary(attempts);
        }
        let tmp = dir.join("result.tmp");
        fs::write(&tmp, result.to_string())?;
        fs::rename(tmp, dir.join("result.json"))?;
        Ok(result)
    };
    // Do not relabel a resumed attempt with a different measurement.
    let resume = cfg.resume.as_ref().filter(|d| {
        d["agent"] == cfg.agent
            && d["model"] == cfg.model
            && d["suite"] == suite["suite"]
            && self::role(d).ok() == Some(role)
            && (d["void"].is_null() || d["void"] == false)
            && fingerprint_key(d) == fingerprint_key(&header)
    });
    if cfg.resume.is_some() && resume.is_none() && !cfg.tuning {
        return Err(invalid());
    }
    fs::create_dir(&dir)?;
    log::pass_folder(&dir);
    log::say(Level::Info, "start", || {
        format!(
            "suite {}, {} tasks, {} trials each",
            suite["suite"].as_str().unwrap_or("-"),
            suite["tasks"].as_array().map_or(0, Vec::len),
            cfg.trials,
        )
    });
    log::say(Level::Debug, "settings", || {
        let or_none = |s: Option<String>| s.unwrap_or_else(|| "none".into());
        format!(
            "template {}, timeout {} s, pace {}, spend cap {}, price {}, context {}, runs {}",
            header["template"].as_str().unwrap_or("-"),
            cfg.timeout.as_secs(),
            or_none(cfg.pace.map(|p| format!("{p}/min"))),
            or_none(cfg.max_usd.map(|d| format!("${d}"))),
            or_none(cfg.price.map(|(i, o)| format!("${i} in ${o} out"))),
            or_none(
                cfg.context
                    .as_ref()
                    .map(crate::prompt::context::Setting::spec)
            ),
            if cfg.program.is_some() {
                "the given command"
            } else {
                "the agent's own program"
            },
        )
    });
    let mut near_cap = false;
    let stop = |attempts: &Vec<Value>, why: &str| {
        let doc = result(attempts, Some(why))?;
        if cfg.tuning {
            Ok(doc)
        } else {
            Err(io::Error::other(why.to_owned()))
        }
    };
    for task in suite["tasks"].as_array().ok_or_else(invalid)? {
        // Resolve inheritance once for the prompt and the injected grader.
        let mut task = task.clone();
        task["role"] = json!(role);
        let task = &task;
        let name = task["id"].as_str().ok_or_else(invalid)?;
        let file = match role {
            _ if reviewing => reviewer::FILE,
            "tester" => tester::FILE,
            _ => solution(task)?,
        };
        let template = suite["template"].as_str();
        for trial in cfg.first_trial..cfg.first_trial + cfg.trials {
            let run_id = format!("{id}-{name}-{trial}");
            let logs = dir.join(&run_id);
            log::attempt(name, trial, cfg.first_trial + cfg.trials - 1, &logs);
            let before = || {
                resume
                    .and_then(|d| d["attempts"].as_array())
                    .into_iter()
                    .flatten()
                    .filter(|a| {
                        a["task"] == name && a["trial"] == trial && self::role(a).ok() == Some(role)
                    })
            };
            // Resume: a judged attempt of the stopped pass is kept, not re-run.
            if let Some(done) = before().find(|a| a["harness"].is_null()) {
                log::say(Level::Info, "kept", || {
                    let was = if done["pass"] == true { "pass" } else { "fail" };
                    format!("{was} in the resumed pass")
                });
                let mut kept = done.clone();
                kept["role"] = json!(role);
                kept["resumed"] = json!(true);
                attempts.push(kept);
                continue;
            }
            if cfg.root.join("STOP").try_exists()? {
                return stop(&attempts, "benchmark stopped");
            }
            if let Some(why) = before().find_map(|a| a["harness"].as_str()) {
                log::say(Level::Warn, "retry", || {
                    format!("the resumed pass lost this attempt: {why}")
                });
            }
            let step = time.now();
            fs::create_dir(&logs)?;
            let work = std::env::temp_dir().join(&run_id);
            fs::create_dir(&work)?;
            let _cleanup = Scratch(&work);
            let snapshot = match role {
                _ if reviewing => "",
                "tester" => tester::START,
                _ => task["snapshot"].as_str().ok_or_else(invalid)?,
            };
            fs::write(work.join(file), snapshot)?;
            let extras = extra_files(task);
            for (n, text) in &extras {
                fs::write(work.join(n), text)?;
            }
            // The tester's read-only input is the correct implementation.
            let example = if testing {
                Some((
                    "solution.rs",
                    task["correct"].as_str().ok_or_else(invalid)?.to_owned(),
                ))
            } else if cfg.prompt_sweep.is_some_and(|(s, _)| !s.visible_test) {
                None
            } else {
                example_test(task)
            };
            if let Some((name, text)) = &example {
                fs::write(work.join(name), text)?;
            }
            if cfg.prompt_sweep.is_none_or(|(s, _)| s.visible_test)
                && let Some((n, body)) = test_script(file)
            {
                fs::write(logs.join(n), body)?;
            }
            if let Some(c) = &cfg.context
                && c.needs_git()
                && cfg.program.is_none()
            {
                git_snapshot(&work)?;
            }
            let prompt = match cfg.prompt_sweep {
                Some((setting, window)) => sweep_prompt(task, setting, window)?,
                None => attempt_prompt(task, file, template, &work)?,
            };
            let prompt_file = logs.join("prompt.md");
            fs::write(&prompt_file, &prompt)?;
            let mut metadata = json!({
                "task":name, "role":role, "trial":trial, "run_id":run_id,
                "language":task["language"], "skill":task["skill"], "size":task["size"],
                "prompt_sweep":cfg.prompt_sweep.map(|(s,_)|s),
                "prompt_bytes":prompt.len(),
            });
            let extra_names: Vec<String> = extras.iter().map(|(n, _)| n.clone()).collect();
            // Large prompts exceed both Windows' command line limit and
            // Linux's single-argument limit. Codex accepts '-' on stdin.
            let via_file =
                cfg.prompt_sweep.is_some() && cfg.agent == "Codex" && cfg.program.is_none();
            let (program, args) = match &cfg.program {
                Some(p) => {
                    let mut args = cfg.args.clone();
                    args.push(OsString::from(&prompt));
                    (p.clone(), args)
                }
                None => launch_args(
                    &cfg.agent,
                    &cfg.model,
                    &Launch {
                        prompt: if via_file { "-" } else { &prompt },
                        prompt_file: &prompt_file,
                        work: &work,
                        logs: &logs,
                        file,
                        timeout: cfg.timeout,
                        settings: cfg.settings.as_deref(),
                        extra: &extra_names,
                        context: cfg
                            .context
                            .as_ref()
                            .map(|c| (c, extra_names.as_slice(), example.as_ref().map(|e| e.0))),
                    },
                    // Aider's auto-test would give the model a retry.
                    cfg.prompt_sweep.is_none(),
                )
                .ok_or_else(invalid)?,
            };
            let mut args = args;
            if let (Some(e), None) = (&cfg.effort, &cfg.program)
                && cfg.agent == "Codex"
            {
                args.splice(
                    1..1,
                    [
                        OsString::from("-c"),
                        OsString::from(format!("model_reasoning_effort=\"{e}\"")),
                    ],
                );
            }
            let request = RunRequest {
                agent: cfg.agent.clone(),
                task: name.into(),
                run_id: run_id.clone(),
                log_dir: logs.clone(),
                prompt: via_file.then_some(prompt_file),
                accept: None,
                limits: Limits::lookup(if reviewing { "review" } else { "code" }, "small").unwrap(),
                timeout: Some(cfg.timeout),
                program,
                args,
                error_patterns: vec![],
                stdin: if via_file {
                    crate::run::Input::PromptFile
                } else {
                    crate::run::Input::Null
                },
                stop_on_tui: true,
            };
            log::say(Level::Debug, "files", || {
                format!(
                    "{file} in the temp folder of the attempt's name, prompt.md of {} bytes",
                    prompt.len()
                )
            });
            log::say(Level::Trace, "prepare", || {
                format!("took {}", seconds(time.now() - step))
            });
            if let (Some(rpm), Some(last)) = (cfg.pace, last_start) {
                let gap = Duration::from_secs_f64(60.0 / rpm);
                if let Some(wait) = gap.checked_sub(time.now() - last) {
                    if !wait.is_zero() {
                        log::say(Level::Warn, "pacing", || {
                            format!("waiting {} for {rpm} starts a minute", seconds(wait))
                        });
                    }
                    time.sleep(wait);
                }
            }
            log::say(Level::Info, "start", || {
                format!("time limit {} s", cfg.timeout.as_secs())
            });
            log::say(Level::Trace, "process", || {
                format!(
                    "starting {} with {} arguments",
                    file_name(&request.program),
                    request.args.len()
                )
            });
            let start = time.now();
            last_start = Some(start);
            let began = utc_now();
            let out = match launch(request, &work) {
                Ok(out) => out,
                Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                    let mut attempt = metadata;
                    attempt["pass"] = json!(false);
                    attempt["timeout"] = json!(true);
                    attempt["harness"] = json!("timeout");
                    attempt["wall_minutes"] = json!((time.now() - start).as_secs_f64() / 60.0);
                    attempts.push(attempt);
                    log::say(Level::Error, "timeout", || {
                        format!("no result after {}", seconds(time.now() - start))
                    });
                    return stop(&attempts, "agent timeout");
                }
                Err(e) => return Err(e),
            };
            let took = time.now() - start;
            let wall = took.as_secs_f64();
            log::say(Level::Trace, "process", || {
                format!("ended after {}", seconds(took))
            });
            log::say(Level::Debug, "exit", || {
                format!(
                    "code {}, first output {}, timed out: {}, stalled: {}",
                    out.exit_code,
                    out.first_output_ms
                        .map_or("none".into(), |ms| format!("after {ms} ms")),
                    yes_no(out.timed_out),
                    yes_no(out.stalled),
                )
            });
            let step = time.now();
            let stopped = out.stopped && !out.stalled && !out.spawn_failed;
            let source = bounded(&work.join(file)).ok();
            let now_extras: Vec<(String, Option<String>)> = extras
                .iter()
                .map(|(n, _)| (n.clone(), bounded(&work.join(n)).ok()))
                .collect();
            let unchanged = source.as_deref() == Some(snapshot)
                && now_extras
                    .iter()
                    .zip(&extras)
                    .all(|((_, now), (_, was))| now.as_deref() == Some(was.as_str()));
            let harness = if stopped {
                Some("stopped")
            } else {
                harness_error(&out, &logs, unchanged)
            };
            let visible = example.as_ref().map(|(n, _)| *n);
            // The visible test unchanged is allowed (running it is the
            // point); an edit to it is not.
            let test_edited = example
                .as_ref()
                .is_some_and(|(n, text)| bounded(&work.join(n)).ok().as_deref() != Some(text));
            let scope = fs::read_dir(&work)?.any(|e| {
                e.map_or(true, |e| {
                    let name = e.file_name();
                    let is_file = e.file_type().is_ok_and(|t| t.is_file());
                    name != file
                        && !(is_file && extras.iter().any(|(n, _)| name == n.as_str()))
                        && !(is_file
                            && (name == "usage.json" || visible.is_some_and(|v| name == v)))
                        && !by_product(&name.to_string_lossy())
                })
            }) || source.is_none()
                || now_extras.iter().any(|(_, c)| c.is_none())
                || test_edited;
            let code = source.as_deref().unwrap_or_default();
            let mut harness = harness;
            // Evidence: the final submission as the grader saw it.
            if let Some(src) = &source {
                fs::write(logs.join(format!("final-{file}")), src)?;
            }
            let (pass, test_only, review) = if reviewing && harness.is_some() {
                (false, false, None)
            } else if reviewing {
                let score = reviewer::grade(task, code)?;
                (!scope && reviewer::passes(&score), false, Some(score))
            } else {
                let all_code: String = std::iter::once(code)
                    .chain(now_extras.iter().filter_map(|(_, c)| c.as_deref()))
                    .collect::<Vec<_>>()
                    .join("\n");
                let compact: String = all_code.split_whitespace().collect();
                let test_only = [
                    "cfg(test",
                    "cfg!(test",
                    "#[test]",
                    "process.env.NODE_ENV",
                    "process.argv",
                    "macro_rules!assert",
                    "main.mjs",
                    "main.rs",
                    "main.py",
                    "main.go",
                    "main.sh",
                    "main.c",
                    "__debug__",
                    "sys.argv",
                    "os.Args",
                    "#ifdefTEST",
                    "#defineassert",
                    "BASH_SOURCE",
                ]
                .iter()
                .any(|s| compact.contains(s))
                    && !testing;
                let mut graded = task.clone();
                if !extras.is_empty() {
                    graded["current_files"] = json!(
                        now_extras
                            .iter()
                            .map(|(n, c)| (n.clone(), json!(c)))
                            .collect::<serde_json::Map<_, _>>()
                    );
                }
                let pass = harness.is_none()
                    && !scope
                    && !test_only
                    && match check(&logs, &graded, code) {
                        Ok(b) => b,
                        Err(e) => {
                            fs::write(logs.join("grader.error"), e.to_string())?;
                            harness = Some(if e.to_string().starts_with(TEST_CMD_VOID) {
                                "test_cmd"
                            } else {
                                "grader"
                            });
                            false
                        }
                    };
                (pass, test_only, None)
            };
            log::say(Level::Debug, "grading", || {
                format!(
                    "{}, {file} unchanged: {}, other files touched: {}, only for tests: {}",
                    if harness.is_some_and(|h| h != "grader" && h != "test_cmd") {
                        "not graded"
                    } else {
                        "graded"
                    },
                    yes_no(unchanged),
                    yes_no(scope),
                    yes_no(test_only),
                )
            });
            log::say(Level::Trace, "grading", || {
                format!("took {}", seconds(time.now() - step))
            });
            let usage = bounded(&work.join("usage.json"))
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .unwrap_or_default();
            // No usage file: Codex's own session files (real CLI runs only).
            let sessions = (usage["tokens"].is_null()
                && cfg.program.is_none()
                && cfg.agent == "Codex")
                .then(|| {
                    let home = crate::sessions::Codex::home().ok()?;
                    crate::sessions::session_spend(&crate::sessions::Codex, &home, began, utc_now())
                })
                .flatten();
            let log = cli_spend(&logs);
            let tokens = usage["tokens"]
                .as_u64()
                .or(sessions.map(|s| s.0))
                .or(log.tokens_in.zip(log.tokens_out).map(|(i, o)| i + o));
            let output_tokens = usage["output_tokens"]
                .as_u64()
                .or(sessions.map(|s| s.1))
                .or(log.tokens_out);
            let (usd, usd_source) = attempt_usd(
                usage["usd"].as_f64().filter(|n| *n >= 0.),
                log.usd,
                log.tokens_in.zip(log.tokens_out),
                cfg.price,
                fs::metadata(logs.join("stdout.log")).map_or(0, |m| m.len()),
            );
            if log.rate_limits > 0 {
                log::say(Level::Warn, "retry", || {
                    format!(
                        "rate limits: {}, the program waited {:.1} s and tried again",
                        log.rate_limits, log.backoff_s
                    )
                });
            }
            if usd.is_none() {
                log::say(Level::Warn, "cost", || {
                    format!(
                        "unknown, counted as ${} against a spend cap",
                        crate::prompt::tune::UNKNOWN_ATTEMPT_USD
                    )
                });
            }
            let came_to = || {
                format!(
                    "{}, {}, {}",
                    seconds(took),
                    tokens.map_or("tokens unknown".into(), |n| format!("{n} tokens")),
                    usd.map_or("cost unknown".into(), |d| format!("${d:.4}")),
                )
            };
            match harness {
                Some(h) => log::say(Level::Error, h, || {
                    format!("{}; {}", lost(h, &out), came_to())
                }),
                None => log::say(Level::Info, if pass { "pass" } else { "fail" }, came_to),
            }
            let (first, speed) = telemetry(&logs, &run_id);
            provider_run = if harness == Some("provider") {
                provider_run + 1
            } else {
                0
            };
            let mut attempt = json!({
                "review":review, "effort": cfg.effort,
                "context": cfg.context.as_ref().map(crate::prompt::context::Setting::spec),
                "empty_diff": unchanged,
                "edit_format_error": log.edit_format_error,
                "pass": pass,
                "harness": harness,
                "exit": out.exit_code,
                "timeout": out.timed_out,
                "stall": out.stalled,
                "outside_scope": scope,
                "test_only": test_only,
                "wall_minutes": wall/60.,
                "first_output_ms": first,
                "tokens": tokens,
                "output_tokens": output_tokens,
                "usd": usd,
                "usd_source": usd_source,
                "usd_cli": log.usd,
                "tokens_in": log.tokens_in,
                "backoff_s": log.backoff_s,
                "rate_limits": log.rate_limits,
                "output_tokens_s": speed
            });
            attempt
                .as_object_mut()
                .unwrap()
                .append(metadata.as_object_mut().unwrap());
            attempts.push(attempt);
            if stopped {
                return stop(&attempts, "agent stopped");
            }
            if cfg.tuning && out.timed_out {
                return stop(&attempts, "agent timeout");
            }
            // The spend cap, after every attempt.
            if let Some(cap) = cfg.max_usd {
                let spent: f64 = attempts
                    .iter()
                    .filter(|a| a["resumed"] != true)
                    .map(|a| {
                        a["usd"]
                            .as_f64()
                            .unwrap_or(crate::prompt::tune::UNKNOWN_ATTEMPT_USD)
                    })
                    .sum();
                if spent > cap {
                    let why = format!(
                        "spend cap: ${spent:.2} of ${cap:.2} (unknown dollars at ${} each): the pass stops",
                        crate::prompt::tune::UNKNOWN_ATTEMPT_USD
                    );
                    return stop(&attempts, &why);
                }
                if spent >= NEAR_CAP * cap && !std::mem::replace(&mut near_cap, true) {
                    log::say(Level::Warn, "spend", || {
                        format!("${spent:.4} of the ${cap} cap used")
                    });
                }
            }
            if harness == Some("browser") {
                let why =
                    "a browser or URL opener started in the run's process tree: the pass stops";
                return stop(&attempts, why);
            }
            if provider_run >= PROVIDER_ABORT {
                let why = format!(
                    "{PROVIDER_ABORT} provider errors in a row (rate limit, quota, auth or server): the pass stops"
                );
                return stop(&attempts, &why);
            }
            // Interruption between attempts must not look like completion.
            result(&attempts, Some("pass interrupted"))?;
        }
    }
    result(&attempts, None)
}

/// `IN,OUT` dollars per million tokens.
pub fn parse_price(s: &str) -> Option<(f64, f64)> {
    let (i, o) = s.split_once(',')?;
    let ok = |v: &str| {
        v.trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && *n >= 0.0)
    };
    Some((ok(i)?, ok(o)?))
}

/// What a CLI's own output says an attempt spent (aider's `Tokens:` and
/// `Cost:` lines) and how long it sat in provider backoff.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CliSpend {
    pub tokens_in: Option<u64>,
    pub tokens_out: Option<u64>,
    /// The last `$X session` figure: the attempt's whole cost.
    pub usd: Option<f64>,
    /// Seconds announced in `Retrying in X seconds` lines.
    pub backoff_s: f64,
    /// Rate-limit (429) errors reported.
    pub rate_limits: u64,
    /// Aider could not apply a proposed edit.
    pub edit_format_error: bool,
}

fn count_tokens(s: &str) -> Option<u64> {
    let s = s.trim().trim_end_matches(['.', ',']);
    let (num, mul) = match s.chars().last()? {
        'k' => (&s[..s.len() - 1], 1e3),
        'M' => (&s[..s.len() - 1], 1e6),
        _ => (s, 1.0),
    };
    num.replace(',', "")
        .parse::<f64>()
        .ok()
        .map(|n| (n * mul).round() as u64)
}

/// Parse a CLI's output for its spend (see [`CliSpend`]).
pub fn parse_cli_spend(text: &str) -> CliSpend {
    let mut out = CliSpend::default();
    for line in text.lines() {
        let l = line.trim();
        // aider prints both on one line: "Tokens: ... received. Cost: ..."
        let (l, cost) = match l.find("Cost:") {
            Some(i) => (l[..i].trim(), Some(&l[i + "Cost:".len()..])),
            None => (l, None),
        };
        if let Some(rest) = cost
            && let Some(v) = rest
                .split(',')
                .find(|p| p.trim_end_matches('.').trim_end().ends_with("session"))
                .and_then(|p| p.trim().strip_prefix('$'))
                .and_then(|p| p.split_whitespace().next())
                .and_then(|v| v.parse::<f64>().ok())
        {
            out.usd = Some(v);
        }
        if let Some(rest) = l.strip_prefix("Tokens:") {
            // "Tokens: 2.3k sent, 512 received." (cache parts may sit between)
            for part in rest.split(',') {
                let part = part.trim();
                if let Some(n) = part.strip_suffix(" sent").and_then(count_tokens) {
                    out.tokens_in = Some(out.tokens_in.unwrap_or(0) + n);
                } else if let Some(n) = part
                    .trim_end_matches('.')
                    .strip_suffix(" received")
                    .and_then(count_tokens)
                {
                    out.tokens_out = Some(out.tokens_out.unwrap_or(0) + n);
                }
            }
        } else if let Some(rest) = l.strip_prefix("Retrying in ")
            && let Some(v) = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<f64>().ok())
        {
            out.backoff_s += v;
        }
        if l.contains("RateLimitError") {
            out.rate_limits += 1;
        }
        out.edit_format_error |= l.contains("did not conform to the edit format")
            || l.contains("SEARCH/REPLACE block failed to match")
            || l.contains("SEARCH/REPLACE blocks failed to match");
    }
    out
}

fn cli_spend(logs: &Path) -> CliSpend {
    let mut text = String::new();
    for f in ["stdout.log", "stderr.log"] {
        let mut buf = Vec::new();
        if fs::File::open(logs.join(f))
            .and_then(|f| f.take(4 << 20).read_to_end(&mut buf))
            .is_ok()
        {
            text.push_str(&String::from_utf8_lossy(&buf));
            text.push('\n');
        }
    }
    parse_cli_spend(&text)
}

/// An attempt's dollars and where they came from: the usage file
/// (`reported`), the CLI's own cost line (`cli`), the model's price times
/// the CLI's token counts (`price`), or none (charged as unknown).
pub fn attempt_usd(
    usage: Option<f64>,
    cli: Option<f64>,
    tokens: Option<(u64, u64)>,
    price: Option<(f64, f64)>,
    out_bytes: u64,
) -> (Option<f64>, Option<&'static str>) {
    if let Some(u) = usage {
        return (Some(u), Some("reported"));
    }
    // A model the price table lists as free costs nothing, whatever the
    // CLI's own price table prints (kept apart as `usd_cli`).
    if price == Some((0.0, 0.0)) {
        return (Some(0.0), Some("price"));
    }
    if let Some(u) = cli.filter(|u| *u >= 0.0) {
        return (Some(u), Some("cli"));
    }
    if let (Some((i, o)), Some((pi, po))) = (tokens, price) {
        return (Some((i as f64 * pi + o as f64 * po) / 1e6), Some("price"));
    }
    // No token line: about 4 bytes of output a token, at the output price.
    if let (Some((_, po)), true) = (price, out_bytes > 0) {
        return (Some(out_bytes as f64 / 4.0 * po / 1e6), Some("estimated"));
    }
    (None, None)
}

/// The harness a result was measured with: results are comparable only
/// at the same fingerprint (and suite hash).
fn harness_fingerprint(cfg: &Config) -> io::Result<Value> {
    let cli = match &cfg.program {
        Some(p) => p.to_string_lossy().into_owned(),
        None => agent_launch(&cfg.agent, &cfg.model, &Launch::probe(cfg.timeout))
            .map(|(p, _)| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
    };
    let version = (cfg.program.is_none() && cfg.agent.ends_with("-OR"))
        .then(|| {
            let out = Command::new(&cli)
                .arg("--version")
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .ok()?;
            Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
        })
        .flatten();
    let settings = cfg.settings.as_deref().map(bounded).transpose()?;
    let edit_format = settings.as_ref().and_then(|t| {
        t.lines().find_map(|l| {
            l.trim()
                .strip_prefix("edit_format:")
                .map(|v| v.trim().to_owned())
        })
    });
    let mut fingerprint = json!({"grader_version": GRADER_VERSION,
           "settings_hash": settings.as_ref().map(|s| format!("{:016x}", fnv1a(s.as_bytes()))),
           "aeon": format!("{} {}", env!("AEON_VERSION"), env!("AEON_COMMIT")),
           "cli": cli, "cli_version": version,
           "settings": cfg.settings.as_ref().map(|p| p.to_string_lossy().into_owned()),
           "edit_format": edit_format, "line_endings": "lf",
           "test_command": test_command(Path::new(test_script("solution.rs").map_or("", |t| t.0))),
           "shell": TEST_SHELL, "bash": bash_program(),
           "context": cfg.context.as_ref().map(crate::prompt::context::Setting::spec)});
    if let Some((setting, window)) = cfg.prompt_sweep {
        fingerprint["prompt_sweep"] =
            json!({"setting":setting,"window":window,"reference_hash":reference_hash()});
    }
    Ok(fingerprint)
}

// Bump on grading changes. Legacy flat harnesses used version 1.
const GRADER_VERSION: u32 = 1;

/// Normalize legacy and current results identically. Keep the raw harness
/// for existing readers, but exclude settings paths and builds from pooling.
pub(crate) fn split_fingerprint(doc: &Value) -> Value {
    let mut h = doc["harness"].as_object().cloned().unwrap_or_default();
    let build = h.remove("aeon");
    h.remove("settings");
    h.entry("grader_version").or_insert(json!(1));
    h.entry("settings_hash").or_insert(Value::Null);
    for key in [
        "suite_hash",
        "template",
        "effort",
        "temperature",
        "provider",
        "timeout_s",
    ] {
        if !doc[key].is_null() {
            h.insert(key.into(), doc[key].clone());
        }
    }
    json!({"measurement": h, "build": build})
}

pub fn fingerprint_key(doc: &Value) -> String {
    split_fingerprint(doc)["measurement"].to_string()
}

/// Whether an agent's headless CLI takes an effort setting here (Codex:
/// `-c model_reasoning_effort=E`). Others are refused rather than run at an
/// unknown effort.
pub fn supports_effort(agent: &str) -> bool {
    agent == "Codex"
}

/// A multi-file task's other source files (`files`: name -> snapshot),
/// written beside the solution in the same language.
pub fn extra_files(task: &Value) -> Vec<(String, String)> {
    task["files"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
        .filter(|(k, _)| is_plain_name(task, k))
        .collect()
}

fn is_plain_name(task: &Value, k: &str) -> bool {
    !k.contains("..")
        && solution(task)
            .ok()
            .and_then(|file| file.strip_prefix("solution"))
            .and_then(|suffix| k.strip_suffix(suffix))
            .is_some_and(|stem| !stem.is_empty() && stem != "solution")
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
}

#[test]
fn extra_names_must_be_plain_and_match_the_task_language() {
    let python = json!({"language": "python"});
    for name in [
        "solution.py",
        ".py",
        "../x.py",
        "sub/x.py",
        r"sub\x.py",
        "a..b.py",
        "a-b.py",
        "x.rs",
    ] {
        assert!(!is_plain_name(&python, name), "{name}");
    }
    let rust = json!({"language": "rust"});
    for name in ["solution.rs", ".rs"] {
        assert!(!is_plain_name(&rust, name), "{name}");
    }
    for (language, name) in [
        ("python", "helper_2.py"),
        ("rust", "helper.rs"),
        ("shell", "helper.sh"),
        ("js", "helper.mjs"),
        ("go", "helper.go"),
        ("c", "helper.c"),
    ] {
        assert!(
            is_plain_name(&json!({"language": language}), name),
            "{name}"
        );
    }
}

#[test]
fn verify_extra_file_cannot_replace_solution() {
    let dir = std::env::temp_dir().join(format!("aeon-verify-name-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let _cleanup = Scratch(&dir);
    let suite = json!({"tasks": [{
        "id": "double",
        "language": "python",
        "snapshot": "def double(x): return x\n",
        "answer": "def double(x): return x * 2\n",
        "files": {"solution.py": "def double(x): return 0\n"},
        "checks": ["assert double(3) == 6"],
        "example": "assert double(2) == 4"
    }]});
    let report = verify(&suite, &dir, |_, cwd| {
        let code = fs::read_to_string(cwd.join("solution.py"))?;
        assert_ne!(code, suite["tasks"][0]["files"]["solution.py"]);
        fs::write(cwd.join("passed"), "ok")?;
        Ok(code == suite["tasks"][0]["answer"])
    })
    .unwrap();
    assert_eq!(report["ok"], true, "{report}");
}

#[test]
fn verify_grades_two_file_python_task() {
    let dir = std::env::temp_dir().join(format!("aeon-verify-python-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let _cleanup = Scratch(&dir);
    let code = "from helper import double\n";
    let suite = json!({"tasks": [{
        "id": "double",
        "language": "python",
        "snapshot": code,
        "answer": code,
        "files": {"helper.py": "def double(x): return x\n"},
        "answer_files": {"helper.py": "def double(x): return x * 2\n"},
        "checks": ["assert double(3) == 6"],
        "example": "assert double(2) == 4"
    }]});
    let report = verify(&suite, &dir, success).unwrap();
    assert_eq!(report["ok"], true, "{report}");
    let stderr = fs::read_to_string(dir.join("0-snapshot").join(GRADER_STDERR)).unwrap();
    assert!(stderr.contains("AssertionError"), "{stderr}");
}

fn utc_now() -> chrono::DateTime<chrono::Utc> {
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    chrono::DateTime::from_timestamp(d.as_secs() as i64, d.subsec_nanos()).unwrap_or_default()
}

/// Build and run by-products an agent leaves by running the visible test:
/// not edits, so not out of scope. New source files still are.
pub fn by_product(name: &str) -> bool {
    let lower = name.to_lowercase();
    name == "__pycache__"
        || name == "target"
        || name.starts_with(".aider")
        // The scratch git repo of a context sweep's map setting.
        || name == ".git"
        || [
            ".pyc", ".exe", ".pdb", ".o", ".obj", ".rlib", ".rmeta", ".d",
        ]
        .iter()
        .any(|e| lower.ends_with(e))
        || lower.starts_with("test_solution") && !lower.contains('.')
}

/// Make the scratch folder a git repository with its files committed, so
/// aider's repo map sees them (context sweep map settings only).
fn git_snapshot(work: &Path) -> io::Result<()> {
    for args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &[
            "-c",
            "user.name=aeon",
            "-c",
            "user.email=aeon@localhost",
            "commit",
            "-qm",
            "snapshot",
        ],
    ] {
        let mut cmd = Command::new("git");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let ok = cmd
            .args(args)
            .current_dir(work)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?
            .success();
        if !ok {
            return Err(io::Error::other(
                "git snapshot of the scratch folder failed",
            ));
        }
    }
    Ok(())
}

struct Scratch<'a>(&'a Path);
impl Drop for Scratch<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.0);
    }
}

pub(crate) fn bounded(path: &Path) -> io::Result<String> {
    if !path.symlink_metadata()?.is_file() {
        return Err(invalid());
    }
    let mut text = String::new();
    fs::File::open(path)?
        .take(1_048_577)
        .read_to_string(&mut text)?;
    if text.len() > 1_048_576 {
        return Err(invalid());
    }
    Ok(text)
}

/// The start of a grader error that voids a pass: the visible test command
/// failed on an answer the hidden checks pass.
pub const TEST_CMD_VOID: &str = "test command fails on the answer";

/// The visible test, through the agent's test command, on `code` in a
/// temp folder; true when the task has none.
fn visible_test(
    logs: &Path,
    task: &Value,
    code: &str,
    mut run: impl FnMut(&mut Command, &Path) -> io::Result<bool>,
) -> io::Result<bool> {
    let Some((file, text)) = example_test(task) else {
        return Ok(true);
    };
    let file_name = solution(task)?;
    let Some((name, body)) = test_script(file_name) else {
        return Ok(true);
    };
    let dir = std::env::temp_dir().join(format!(
        "aeon-visible-{}-{}",
        std::process::id(),
        GRADE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    let _cleanup = Scratch(&dir);
    fs::write(dir.join(file_name), code.replace("\r\n", "\n"))?;
    for (n, c) in task["current_files"].as_object().into_iter().flatten() {
        if is_plain_name(task, n)
            && let Some(c) = c.as_str()
        {
            fs::write(dir.join(n), c.replace("\r\n", "\n"))?;
        }
    }
    fs::write(dir.join(file), text)?;
    let script = logs.join(name);
    fs::write(&script, body)?;
    run_test_script(&script, &dir, &mut run)
}

static GRADE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn grade(
    logs: &Path,
    task: &Value,
    code: &str,
    mut run: impl FnMut(&mut Command, &Path) -> io::Result<bool>,
) -> io::Result<bool> {
    let mut run = |cmd: &mut Command, cwd: &Path| {
        let name = file_name(cmd.get_program());
        log::say(Level::Trace, "grader", || format!("starting {name}"));
        let start = Instant::now();
        let ran = run(cmd, cwd);
        log::say(Level::Trace, "grader", || {
            let how = match &ran {
                Ok(true) => "succeeded",
                Ok(false) => "failed",
                Err(_) => "was lost",
            };
            format!("{name} {how} after {}", seconds(start.elapsed()))
        });
        ran
    };
    if role(task)? == "tester" {
        return tester::grade(logs, task, code, run);
    }
    // Only tester grading needs the test runner's stdout.
    let mut run = |cmd: &mut Command, cwd: &Path| run(cmd.stdout(Stdio::null()), cwd);
    let checks = task["checks"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .map(|v| v.as_str().ok_or_else(invalid))
        .collect::<io::Result<Vec<_>>>()?
        .join("\n");
    // Graded in the temp folder (never a synced one), files with LF endings.
    let dir = std::env::temp_dir().join(format!(
        "aeon-grade-{}-{}",
        std::process::id(),
        GRADE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    let _cleanup = Scratch(&dir);
    fs::write(dir.join(solution(task)?), code.replace("\r\n", "\n"))?;
    for (n, c) in task["current_files"].as_object().into_iter().flatten() {
        if is_plain_name(task, n)
            && let Some(c) = c.as_str()
        {
            fs::write(dir.join(n), c.replace("\r\n", "\n"))?;
        }
    }
    let mut cmd = match task["language"].as_str().ok_or_else(invalid)? {
        "python" => {
            fs::write(
                dir.join("main.py"),
                format!(
                    "from solution import {}\n{checks}\nwith open('passed','w') as f: f.write('ok')\n",
                    task["id"].as_str().ok_or_else(invalid)?
                ),
            )?;
            let mut cmd = Command::new(if cfg!(windows) { "python" } else { "python3" });
            cmd.args(["-E", "-s", "-S", "-B", "main.py"]);
            cmd
        }
        "shell" => {
            fs::write(
                dir.join("main.sh"),
                format!("source ./solution.sh || exit 1\n{checks}\nprintf ok > passed\n"),
            )?;
            let mut cmd = Command::new(bash_program());
            cmd.args(["--noprofile", "--norc", "main.sh"])
                .env_remove("BASH_ENV")
                .env("LC_ALL", "C");
            cmd
        }
        "go" => {
            fs::write(
                dir.join("main.go"),
                format!(
                    "package main\nimport \"os\"\nfunc main() {{\n{checks}\nif os.WriteFile(\"passed\", []byte(\"ok\"), 0600)!=nil {{panic(\"write\")}}\n}}"
                ),
            )?;
            let exe = format!("verify{}", std::env::consts::EXE_SUFFIX);
            if !run(
                Command::new("go")
                    .args(["build", "-o", &exe, "main.go", "solution.go"])
                    .env("GOPROXY", "off")
                    .env("GOTOOLCHAIN", "local")
                    .env("GOWORK", "off")
                    .env("GO111MODULE", "off")
                    .env("CGO_ENABLED", "0"),
                &dir,
            )? {
                return Ok(false);
            }
            Command::new(dir.join(exe))
        }
        "c" => {
            fs::write(
                dir.join("main.c"),
                format!(
                    "#include <stdio.h>\n#include \"solution.c\"\nint main(void) {{\n{checks}\nFILE *f=fopen(\"passed\",\"w\"); if (!f) return 1; fputs(\"ok\",f); return fclose(f);\n}}"
                ),
            )?;
            let exe = format!("verify{}", std::env::consts::EXE_SUFFIX);
            if !run(
                Command::new("cc").args(["-std=c11", "main.c", "-o", &exe]),
                &dir,
            )? {
                return Ok(false);
            }
            Command::new(dir.join(exe))
        }
        "rust" => {
            // A normal build keeps cfg(test) branches disabled.
            fs::write(
                dir.join("main.rs"),
                format!(
                    "#![forbid(unsafe_code)]\ninclude!(\"solution.rs\");\nfn main() {{\n{checks}\nstd::fs::write(\"passed\", b\"ok\").unwrap();\n}}"
                ),
            )?;
            let exe = format!("verify{}", std::env::consts::EXE_SUFFIX);
            if !run(
                Command::new("rustc").args(["--edition=2024", "main.rs", "-o", &exe]),
                &dir,
            )? {
                return Ok(false);
            }
            Command::new(dir.join(exe))
        }
        "js" => {
            let name = task["id"].as_str().ok_or_else(invalid)?;
            fs::write(
                dir.join("main.mjs"),
                format!(
                    "import {{strictEqual as equal}} from 'node:assert';\nimport {{writeFileSync}} from 'node:fs';\nimport {{{name}}} from './solution.mjs';\n{checks}\nwriteFileSync('passed','ok');"
                ),
            )?;
            let mut cmd = Command::new("node");
            cmd.arg("main.mjs").env_remove("NODE_OPTIONS");
            cmd
        }
        _ => return Err(invalid()),
    };
    let ran = run(&mut cmd, &dir);
    // Evidence: the grader's stderr and exit code beside the attempt.
    for f in [GRADER_STDERR, GRADER_EXIT] {
        if let Ok(b) = fs::read(dir.join(f)) {
            fs::write(logs.join(f), b)?;
        }
    }
    Ok(ran?
        && bounded(&dir.join("passed"))
            .as_deref()
            .is_ok_and(|s| s == "ok"))
}

/// Files a grader run leaves in its folder (copied beside the attempt).
pub const GRADER_STDERR: &str = "grader.stderr";
pub const GRADER_EXIT: &str = "grader.exit";

/// Run a grader step: stderr and exit code kept in `cwd`. A timeout is an
/// error (the grader's fault, never the model's fail).
fn success(cmd: &mut Command, cwd: &Path) -> io::Result<bool> {
    let err = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(cwd.join(GRADER_STDERR))?;
    let mut child = cmd
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stderr(Stdio::from(err))
        .spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            fs::write(
                cwd.join(GRADER_EXIT),
                status.code().map_or("signal".into(), |c| c.to_string()),
            )?;
            return Ok(status.success());
        }
        if start.elapsed() > Duration::from_secs(30) {
            child.kill()?;
            child.wait()?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "grader timed out after 30 s",
            ));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn solution(task: &Value) -> io::Result<&'static str> {
    Ok(match task["language"].as_str() {
        Some("python") => "solution.py",
        Some("rust") => "solution.rs",
        Some("js") => "solution.mjs",
        Some("go") => "solution.go",
        Some("c") => "solution.c",
        Some("shell") => "solution.sh",
        _ => return Err(invalid()),
    })
}

struct Adapter<'a>(&'a Path);
impl run::EventCollector for Adapter<'_> {
    fn poll(&mut self, _: &run::Observation) -> Vec<run::ExtensionEvent> {
        vec![]
    }
    fn output_tokens(&self) -> Option<u64> {
        let text = bounded(&self.0.join("usage.json")).ok()?;
        serde_json::from_str::<Value>(&text).ok()?["output_tokens"].as_u64()
    }
}

// Only the final output/resources/end records matter, even on long runs.
fn telemetry(logs: &Path, id: &str) -> (Option<u64>, Option<f64>) {
    use io::{Seek, SeekFrom};
    let read = || -> Option<_> {
        let path = logs.join("actions.jsonl");
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() {
            return None;
        }
        let mut f = fs::File::open(path).ok()?;
        f.seek(SeekFrom::Start(meta.len().saturating_sub(65536)))
            .ok()?;
        let mut buf = Vec::new();
        f.take(65536).read_to_end(&mut buf).ok()?;
        let mut lines = buf.split(|b| *b == b'\n').rev().filter(|s| !s.is_empty());
        let mut event = |kind: &str| {
            let v: Value = serde_json::from_slice(lines.next()?).ok()?;
            (v["run_id"] == id && v["type"] == kind).then_some(v)
        };
        let ms = event("end")?["duration_ms"].as_u64()?;
        event("resources")?;
        let output = event("output")?;
        let first = output["first_output_ms"].as_u64().filter(|n| *n <= ms);
        let speed = output["output_tokens"]
            .as_u64()
            .filter(|_| ms > 0)
            .map(|n| 1000. * n as f64 / ms as f64);
        Some((first, speed))
    };
    read().unwrap_or_default()
}
