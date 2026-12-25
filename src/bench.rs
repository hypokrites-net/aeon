// SPDX-License-Identifier: BSD-3-Clause
//! Pinned, offline grading of supervised agent attempts.
use crate::log::{self, Level};
use crate::quiet;
use crate::run::{self, RunOutcome, RunRequest, held as tree, watchdog::Limits};
use crate::scratch::Scratch;
use crate::wrong_words;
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

mod attempt;
mod failures;
mod flags;
mod grade;
pub(crate) mod launch;
mod outcome;
mod pass;
mod rate;
pub(crate) mod rating;
mod report;
pub(crate) mod reviewer;
mod rust_answer;
mod schedule;
mod spend;
mod suites;
mod tester;
use flags::{Flags, amount, within};
pub use grade::*;
pub use launch::*;
pub use outcome::*;
use pass::*;
pub use schedule::plan as plan_schedule;
pub use spend::*;
pub use suites::*;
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
    io::Error::new(io::ErrorKind::InvalidInput, "invalid benchmark data")
}

/// A stored result. The error names the file.
fn stored(path: &Path) -> io::Result<Value> {
    bounded(path)
        .and_then(|text| Ok(serde_json::from_str(&text)?))
        .map_err(|e| crate::files::at(path, e))
}

fn suite_named(name: &str) -> io::Result<Value> {
    suite(name).ok_or_else(|| wrong_words(format!("there is no suite {name}")))
}

/// Refuse an effort level the agent's program does not take.
fn check_effort(agent: &str, effort: &str) -> io::Result<()> {
    let levels = crate::prompt::effort::EFFORTS;
    if !supports_effort(agent) {
        return Err(wrong_words(format!("--effort: {agent} takes none")));
    }
    if !levels.contains(&effort) {
        return Err(wrong_words(format!(
            "--effort {effort}: must be {}",
            levels.join(", ")
        )));
    }
    Ok(())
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
    /// Maximum billable output tokens per attempt, including thinking.
    answer_limit: Option<u64>,
    /// `--pace N`: at most N attempt starts per minute (free model pools).
    pace: Option<f64>,
    /// `--model-settings FILE`: the aider model settings dispatch uses.
    settings: Option<PathBuf>,
    /// `--max-usd D`: stop the pass once its dollars pass D (checked after
    /// every attempt, reserving the full answer budget for missing usage).
    max_usd: Option<f64>,
    /// `--context SPEC`: a context-sweep setting (prompt::context).
    context: Option<crate::prompt::context::Setting>,
    /// `--trial-index N`: the first trial's number (a sweep runs one trial
    /// per call, the trial loop outside).
    first_trial: usize,
}

/// Repetitions for automatic calibration. Manual passes may run fewer.
pub const CALIBRATION_TRIALS: usize = 3;
/// Per-task timeout of a bench attempt, seconds, unless `--timeout` says.
pub const TASK_TIMEOUT_S: u64 = 900;

include!("book/entry.rs");

/// The flag pair that invokes Aeon as a benchmarker.
pub const BENCHMARK_MODE: [&str; 2] = ["--mode", "benchmark"];

/// Benchmarking happens only in benchmark mode, never as a side effect:
/// `bench run` and `bench rate` are refused unless their flags (before `--`) carry
/// `--mode benchmark`. The pair is removed; other ops pass unchanged.
pub fn benchmark_mode(mut args: Vec<OsString>) -> io::Result<Vec<OsString>> {
    if args.first().is_none_or(|op| op != "run" && op != "rate") {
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
            "benchmarks require benchmark mode: pass --mode benchmark",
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
    let op = args.next().unwrap_or_default();
    let op = op.to_str().unwrap_or_default();
    let mut opts = Flags::new(op);
    let mut words = vec![];
    let mut command = None;
    let mut json = false;
    while let Some(arg) = args.next() {
        if arg == "--" {
            command = Some(
                args.next()
                    .ok_or_else(|| wrong_words("no command after --"))?,
            );
            break;
        }
        let arg = arg
            .into_string()
            .map_err(|_| wrong_words("an argument is not text"))?;
        if arg == "--json" && !json {
            json = true;
        } else if arg.starts_with("--") {
            opts.add(arg, args.next().and_then(|s| s.into_string().ok()))?;
        } else {
            words.push(arg);
        }
    }
    let most = usize::from(op == "import");
    if let Some(word) = words.get(most) {
        return Err(wrong_words(format!("unexpected argument {word}")));
    }
    if command.is_some() && op != "run" {
        return Err(wrong_words(format!("bench {op} takes no command")));
    }
    if op == "rate" && !tuning {
        return rate::execute(opts, json);
    }
    let given = opts.text("--root").map(PathBuf::from);
    let in_state = !tuning && given.is_none();
    let root = root_of(op, given);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    match op {
        "run" => {}
        "import" => {
            opts.done()?;
            let dir = words
                .pop()
                .ok_or_else(|| wrong_words("bench import needs DIR"))?;
            return crate::prompt::tune::import_results(&root, Path::new(&dir));
        }
        "failures" => {
            let ledger = opts.text("--ledger").map(PathBuf::from);
            opts.done()?;
            return failures::read(&root, ledger.as_deref(), json);
        }
        "report" => {
            opts.done()?;
            if !json {
                return Err(wrong_words("bench report needs --json"));
            }
            return report::read(&root, now.as_secs());
        }
        "verify" => {
            let suite = suite_named(&opts.need("--suite")?)?;
            opts.done()?;
            let dir = Scratch::new("verify")?;
            let _watch = tree::Watch::start()?;
            return verify(&suite, &dir, success);
        }
        "schedule" => {
            let path = PathBuf::from(opts.need("--roster")?);
            opts.done()?;
            if !json {
                return Err(wrong_words("bench schedule needs --json"));
            }
            return plan_schedule(
                &stored(&path)?,
                &report::read(&root, now.as_secs())?,
                now.as_secs(),
                root.join("STOP").try_exists()?,
            );
        }
        _ => return Err(wrong_words(format!("unknown bench action {op:?}"))),
    }
    if json {
        return Err(wrong_words(
            "bench run has no option --json, it always prints JSON",
        ));
    }
    let provider = opts.text("--provider").unwrap_or_else(|| "unknown".into());
    let agent = opts.need("--agent")?;
    let model = opts.text("--model").unwrap_or_else(|| "unknown".into());
    let trials = opts
        .get("--trials", "1 to 10", within(1, 10))?
        .unwrap_or(CALIBRATION_TRIALS as u64) as usize;
    let mut suite = suite_named(opts.text("--suite").as_deref().unwrap_or("core"))?;
    let template = opts.text("--template");
    let effort = opts.text("--effort");
    if let Some(e) = &effort {
        check_effort(&agent, e)?;
    }
    let resume = match opts.text("--resume") {
        Some(dir) => Some(resumed(&root, Path::new(&dir))?),
        None => None,
    };
    let price = opts.get("--price", "IN,OUT dollars per million tokens", parse_price)?;
    let answer_limit = opts.get("--answer-limit", "1 or more", within(1, u64::MAX))?;
    let pace = opts.get("--pace", "above 0", |s| amount(s).filter(|n| *n > 0.))?;
    let settings = opts.text("--model-settings").map(PathBuf::from);
    let max_usd = opts.get("--max-usd", "a number of dollars, 0 or more", amount)?;
    let context = opts.get("--context", "a context setting of this agent", |c| {
        crate::prompt::context::Setting::parse(c).filter(|s| s.fits(&agent))
    })?;
    let first_trial = opts
        .get("--trial-index", "1 to 10, with --context", |t| {
            within(1, 10)(t).filter(|_| context.is_some())
        })?
        .unwrap_or(1) as usize;
    let timeout = opts
        .get("--timeout", "1 to 7200 seconds", within(1, 7200))?
        .unwrap_or(TASK_TIMEOUT_S);
    opts.done()?;
    if let Some((setting, _)) = prompt_sweep {
        suite["template"] = json!(setting.id());
    } else if let Some(t) = template {
        let name = suite["suite"].as_str().unwrap_or_default();
        if role(&suite)? != "coder" {
            return Err(wrong_words(format!(
                "--template {t}: {name} is no coder suite"
            )));
        }
        let tier = crate::prompt::ab::template_by_id(&t)
            .ok_or_else(|| wrong_words(format!("--template {t}: there is no such template")))?
            .tier;
        // T2/T3 inline a visible test: only suites whose tasks carry an example.
        if tier != crate::prompt::tiers::Tier::T1
            && suite["tasks"]
                .as_array()
                .is_none_or(|ts| ts.iter().any(|t| !t["example"].is_string()))
        {
            return Err(wrong_words(format!(
                "--template {t}: {name} has tasks without a visible test"
            )));
        }
        suite["template"] = json!(t);
    }
    if command.is_none() {
        // The agent's own CLI runs, so it must be one that starts without a
        // screen, with the model passed to it.
        if agent_launch(&agent, &model, &Launch::probe(Duration::from_secs(timeout))).is_none() {
            return Err(wrong_words(format!(
                "cannot start {agent} with model {model} by itself, give its command after --"
            )));
        }
        // The browser guard must be in place first.
        run::check_noop_browser(run::noop_browser())?;
    }
    let _watch = tree::Watch::start()?;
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
        answer_limit,
        pace,
        settings,
        max_usd,
        context,
        first_trial,
    };
    if suite_role(&suite)? == "tester" {
        tester::preflight(&suite, success)?;
    }
    let doc = batch(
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
    )?;
    if in_state {
        rating::record(&cfg.root.join(pass_id(now)), &doc)?;
    }
    Ok(doc)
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
            let limit = Duration::from_secs(60);
            let out = quiet::output(
                quiet::command(&cli).arg("--version"),
                vec![],
                limit,
                1 << 16,
            );
            let out = out.ok()?;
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
const GRADER_VERSION: u32 = 3;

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

pub(crate) fn bounded(path: &Path) -> io::Result<String> {
    if !path.symlink_metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let mut text = String::new();
    fs::File::open(path)?
        .take(1_048_577)
        .read_to_string(&mut text)?;
    if text.len() > 1_048_576 {
        return Err(io::Error::other("over 1 MiB"));
    }
    Ok(text)
}
