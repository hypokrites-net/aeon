// SPDX-License-Identifier: BSD-3-Clause
//! What Aeon keeps of a run to explain it later: what was asked, what the
//! CLI said it used, how it ended and why. One JSON object, `record.json` in
//! the run's log folder; `aeon run` also puts it into the event log. Secrets
//! are blanked, and the prompt is a path or a hash, never its text.
use super::{RunOutcome, RunRequest};
use crate::{cause, secrets};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

pub const FILE: &str = "record.json";
/// Bytes kept of the end of each output.
pub const TAIL: usize = 2048;

/// Everything a record can hold beside the run's names, each optional.
pub const FIELDS: &[&str] = &[
    "model_asked",
    "model_used",
    "effort_asked",
    "effort_used",
    "cli",
    "cli_version",
    "command",
    "prompt",
    "first_output_ms",
    "output_bytes",
    "files_changed",
    "stdout_tail",
    "stderr_tail",
    "cause",
    "cause_line",
];

/// What only the supervisor knows.
#[derive(Default)]
pub(crate) struct Seen {
    pub spawn_error: Option<String>,
    pub resumed: bool,
    pub lost: bool,
    /// Why a run that slept, or was to sleep, could not go on: its tool no
    /// longer knows the session, or what it goes on from could not be kept.
    pub gone: Option<String>,
    pub stalled: Option<String>,
    /// Files before the start and after the end ([`super::watchdog::files`]).
    pub before: Option<BTreeMap<u64, u64>>,
    pub after: Option<BTreeMap<u64, u64>>,
}

/// The model and effort a command line asks for, without secrets.
pub fn asked(args: &[String]) -> (Option<String>, Option<String>) {
    let (model, effort) = crate::recognition::asked(args);
    let clean = |v: Option<String>| v.map(|v| secrets::blank(&v));
    (clean(model), clean(effort))
}

/// The model, effort and version a CLI's own output names.
#[derive(Debug, Default, PartialEq)]
pub struct Said {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub version: Option<String>,
}

/// Read them from the first lines a CLI prints (Codex and aider print a
/// header, Claude and Codex JSON events).
pub fn said(head: &str) -> Said {
    let mut out = Said::default();
    let word = |s: &str| {
        let w = s.split_whitespace().next()?;
        (w.len() <= 256).then(|| w.to_owned())
    };
    for line in head.lines().take(60).map(str::trim) {
        if line.starts_with('{') {
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let first =
                v["type"] == "system" || v["type"].as_str().is_some_and(|t| t.contains("start"));
            if first && out.model.is_none() {
                out.model = v["model"].as_str().and_then(word);
            }
            if first && out.version.is_none() {
                out.version = v["claude_code_version"].as_str().and_then(word);
            }
            continue;
        }
        for name in ["model:", "Model:", "Main model:"] {
            if let Some(rest) = line.strip_prefix(name)
                && out.model.is_none()
            {
                out.model = word(rest);
            }
        }
        if let Some(rest) = line.strip_prefix("reasoning effort:")
            && out.effort.is_none()
        {
            out.effort = word(rest);
        }
        if out.version.is_none()
            && (line.starts_with("OpenAI Codex v") || line.starts_with("Aider v"))
        {
            out.version = crate::discover::parse_version(line);
        }
    }
    out
}

/// The command with secrets blanked and the prompt as a hash. A prompt is
/// what follows a prompt flag, or a word of several lines or many words;
/// what a shell is given to run is a command.
fn command(program: &str, args: &[String]) -> (Vec<String>, Option<Value>) {
    let mut prompt = None;
    let mut out = vec![program.to_owned()];
    let mut before = "";
    for arg in args {
        let words = arg.split_whitespace().count();
        let flagged = matches!(before, "-p" | "--print" | "--prompt" | "--message") && words > 1;
        let shell = matches!(before, "-c" | "-lc" | "/c" | "/C" | "-Command");
        let long = arg.contains('\n') || words > 8;
        // Settings are JSON; they say what the CLI was allowed to do.
        let settings = arg.starts_with('{') && serde_json::from_str::<Value>(arg).is_ok();
        if (flagged || long) && !settings && (!shell || arg.len() > 4096) {
            let hash = format!("{:016x}", crate::bench::fnv1a(arg.as_bytes()));
            out.push(format!("[prompt {hash}, {} bytes]", arg.len()));
            prompt = Some(json!({"hash": hash, "bytes": arg.len()}));
        } else {
            out.push(arg.clone());
        }
        before = arg;
    }
    (secrets::args(&out), prompt)
}

/// How many files were added, removed or changed.
fn changed(before: &BTreeMap<u64, u64>, after: &BTreeMap<u64, u64>) -> usize {
    let gone = before.keys().filter(|k| !after.contains_key(k)).count();
    gone + after
        .iter()
        .filter(|(k, v)| before.get(k) != Some(v))
        .count()
}

/// The first and the last bytes of an output file, and its length.
fn ends(path: &Path) -> io::Result<(String, Vec<u8>, u64)> {
    const HEAD: u64 = 32 * 1024;
    const LAST: u64 = 8 * TAIL as u64 + 1;
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let mut head = Vec::new();
    (&mut file).take(HEAD).read_to_end(&mut head)?;
    file.seek(SeekFrom::Start(len.saturating_sub(LAST)))?;
    let mut last = Vec::new();
    file.take(LAST).read_to_end(&mut last)?;
    Ok((String::from_utf8_lossy(&head).into_owned(), last, len))
}

/// The end of a run's output in `logs` ([`secrets::tail`]).
pub(crate) fn output_tail(logs: &Path, name: &str) -> String {
    ends(&logs.join(name)).map_or(String::new(), |(_, last, _)| secrets::tail(&last, TAIL))
}

// Require evidence of a broken connection. A later compile error still counts.
fn disconnected(stderr: &str, stdout: &str) -> bool {
    [stderr, stdout].iter().any(|s| {
        s.lines()
            .rev()
            .filter(|l| !l.is_empty())
            .take(3)
            .any(|line| {
                let lower = line.to_ascii_lowercase();
                [
                    "disconnected",
                    "connection reset",
                    "connection closed",
                    "connection lost",
                    "connection timed out",
                    "broken pipe",
                    "stream ended",
                    "network error",
                    "econnreset",
                    "etimedout",
                    "socket hang up",
                ]
                .iter()
                .any(|msg| lower.contains(msg))
            })
    })
}

/// The record of a run that just ended.
pub(crate) fn of(req: &RunRequest, state: &Path, out: &RunOutcome, seen: &Seen) -> Value {
    let program = req.program.to_string_lossy().into_owned();
    let args: Vec<String> = req
        .args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let (words, mut prompt) = command(&program, &args);
    if let Some(path) = &req.prompt {
        prompt = Some(json!({"path": path.to_string_lossy()}));
    }
    let cli = Path::new(&program).file_stem().map_or_else(
        || program.clone(),
        |name| name.to_string_lossy().into_owned(),
    );
    let (model, effort) = asked(&args);
    let read = ["stdout.log", "stderr.log"].map(|n| ends(&req.log_dir.join(n)).ok());
    let bytes = read.iter().flatten().map(|r| r.2).reduce(|a, b| a + b);
    let mut told = Said::default();
    for (head, _, _) in read.iter().flatten() {
        let s = said(head);
        told.model = told.model.or(s.model);
        told.effort = told.effort.or(s.effort);
        told.version = told.version.or(s.version);
    }
    let [stdout, stderr] = read.map(|r| r.map_or(String::new(), |r| secrets::tail(&r.1, TAIL)));
    let files = seen
        .before
        .as_ref()
        .zip(seen.after.as_ref())
        .map(|(b, a)| changed(b, a) as u64);
    let (cause, line) = cause::of(&cause::Facts {
        exit: Some(out.exit_code.into()),
        spawn_error: seen.spawn_error.as_deref(),
        stopped: out.stopped && !out.stalled,
        timed_out: out.timed_out,
        stalled: out
            .stalled
            .then(|| seen.stalled.as_deref().unwrap_or("stalled")),
        output_bytes: bytes,
        stdout: &stdout,
        stderr: &stderr,
        files_changed: files,
        change_asked: req.limits.role == "code",
    });
    let cause = if seen.lost {
        crate::ledger::own::LOST
    } else if seen.resumed
        && out.exit_code != 0
        && matches!(cause, "failed" | "provider" | "no change")
        && disconnected(&stderr, &stdout)
    {
        "interrupted"
    } else {
        cause
    };
    // It was closed, not asked to stop: the line says what to do about it.
    let line = match &seen.gone {
        Some(why) if cause == "stopped" => why.clone(),
        _ => line,
    };
    let version = told
        .version
        .or_else(|| crate::discover::known_version(state, &cli));
    let mut record = Map::new();
    for (key, value) in [
        ("run_id", json!(req.run_id)),
        ("agent", json!(req.agent)),
        ("task", json!(req.task)),
        ("role", json!(req.limits.role)),
        ("exit", json!(out.exit_code)),
        ("model_asked", json!(model)),
        ("model_used", json!(told.model)),
        ("effort_asked", json!(effort)),
        ("effort_used", json!(told.effort)),
        ("cli", json!(cli)),
        ("cli_version", json!(version)),
        ("command", json!(words)),
        ("prompt", json!(prompt)),
        ("first_output_ms", json!(out.first_output_ms)),
        ("output_bytes", json!(bytes)),
        ("files_changed", json!(files)),
        ("stdout_tail", json!(stdout)),
        ("stderr_tail", json!(stderr)),
        ("cause", json!(cause)),
        ("cause_line", json!(secrets::blank(&line))),
    ] {
        if !value.is_null() {
            record.insert(key.into(), value);
        }
    }
    Value::Object(record)
}

/// Keep a record beside the run's output. A run never fails for it.
pub(crate) fn save(logs: &Path, record: &Value) {
    let write = || -> io::Result<()> {
        crate::files::replace(&logs.join(FILE), &crate::canonical::to_vec_pretty(record)?)
    };
    if let Err(e) = write() {
        eprintln!("Aeon: the record of the run was not kept ({e})");
    }
}

/// The record in a log folder; None when there is none.
pub fn load(logs: &Path) -> Option<Value> {
    let text = crate::bounded::read_text(&logs.join(FILE), 1 << 20).ok()?;
    serde_json::from_str(&text).ok().filter(Value::is_object)
}

/// Blank what an end record from elsewhere holds, and give it a cause when it
/// has an output to read one from.
pub(crate) fn complete(end: &mut Map<String, Value>) {
    for key in ["stdout_tail", "stderr_tail", "cause_line"] {
        if let Some(Value::String(text)) = end.get_mut(key) {
            *text = match key {
                "cause_line" => secrets::blank(text),
                _ => secrets::tail(text.as_bytes(), TAIL),
            };
        }
    }
    match end.get_mut("command") {
        Some(Value::String(line)) => *line = secrets::blank(line),
        Some(Value::Array(words)) => {
            let plain: Vec<String> = words
                .iter()
                .map(|w| w.as_str().map_or_else(|| w.to_string(), str::to_owned))
                .collect();
            *words = secrets::args(&plain).into_iter().map(Value::from).collect();
        }
        _ => {}
    }
    let text = |key: &str| end.get(key).and_then(Value::as_str);
    if text("cause").is_some() || (text("stdout_tail"), text("stderr_tail")) == (None, None) {
        return;
    }
    let number = |key: &str| end.get(key).and_then(Value::as_u64);
    let (cause, line) = cause::of(&cause::Facts {
        exit: end.get("exit").and_then(Value::as_i64),
        output_bytes: number("output_bytes"),
        stdout: text("stdout_tail").unwrap_or_default(),
        stderr: text("stderr_tail").unwrap_or_default(),
        files_changed: number("files_changed"),
        change_asked: text("role").is_none_or(|r| matches!(r, "code" | "coder")),
        ..Default::default()
    });
    end.insert("cause".into(), cause.into());
    end.insert("cause_line".into(), line.into());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(w: &[&str]) -> Vec<String> {
        w.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_asked_model_and_effort_are_read_from_each_cli_form() {
        for (args, model, effort) in [
            (
                &["--model", "m", "--effort", "high"][..],
                Some("m"),
                Some("high"),
            ),
            (&["--model=m", "--effort=low"], Some("m"), Some("low")),
            (
                &["exec", "-c", "model_reasoning_effort=\"high\"", "-m", "g"],
                Some("g"),
                Some("high"),
            ),
            (&["-m", "fix the bug"], None, None),
            (
                &["-c", "model=\"g\"", "--effort", "default"],
                Some("g"),
                None,
            ),
            (&["--model", "--effort", "x"], None, Some("x")),
        ] {
            let got = asked(&words(args));
            assert_eq!(
                (got.0.as_deref(), got.1.as_deref()),
                (model, effort),
                "{args:?}"
            );
        }
    }

    #[test]
    fn what_a_cli_says_of_itself_is_read() {
        let codex = "OpenAI Codex v0.98.0 (research preview)\n--------\nmodel: gpt-x\nreasoning effort: high\n";
        let got = said(codex);
        assert_eq!(
            (
                got.model.as_deref(),
                got.effort.as_deref(),
                got.version.as_deref()
            ),
            (Some("gpt-x"), Some("high"), Some("0.98.0"))
        );
        let claude = r#"{"type":"system","model":"claude-x","claude_code_version":"2.1.3"}"#;
        assert_eq!(said(claude).model.as_deref(), Some("claude-x"));
        assert_eq!(said(claude).version.as_deref(), Some("2.1.3"));
        let aider = "Aider v0.86.1\nModel: openrouter/z with diff edit format\n";
        assert_eq!(said(aider).model.as_deref(), Some("openrouter/z"));
        assert_eq!(said("the model: is good"), Said::default());
    }

    #[test]
    fn a_kept_command_has_no_prompt_text_and_no_secret() {
        let (got, prompt) = command(
            "agy",
            &words(&[
                "--api-key",
                "abc",
                "--effort",
                "high",
                "-p",
                "Fix the login page",
            ]),
        );
        assert_eq!(
            got[..5],
            words(&["agy", "--api-key", "[redacted]", "--effort", "high"])
        );
        assert!(
            got[6].starts_with("[prompt ") && got[6].ends_with(", 18 bytes]"),
            "{got:?}"
        );
        assert_eq!(prompt.unwrap()["bytes"], 18);
        let (got, prompt) = command(
            "bash",
            &words(&["-c", "cd x && TOKEN=abc cargo test -- a b c d e f"]),
        );
        assert_eq!(got[2], "cd x && TOKEN=[redacted] cargo test -- a b c d e f");
        assert!(prompt.is_none());
        let (got, _) = command("codex", &words(&["exec", "line one\nline two"]));
        assert!(!got.join(" ").contains("line"));
        let rules = r#"{"permissions": {"allow": ["a b c d", "e f g h i j k"]}}"#;
        assert_eq!(command("agy", &words(&["--settings", rules])).0[2], rules);
    }

    #[test]
    fn an_end_record_from_elsewhere_gets_its_cause_and_loses_its_secrets() {
        let mut end = json!({"event":"end","exit":1,"command":["x","--token","abc"],
            "stderr_tail":"API_KEY=abc\nerror code: 429"});
        let map = end.as_object_mut().unwrap();
        complete(map);
        assert_eq!(map["command"], json!(["x", "--token", "[redacted]"]));
        assert_eq!(map["stderr_tail"], "API_KEY=[redacted]\nerror code: 429");
        assert_eq!(
            (&map["cause"], &map["cause_line"]),
            (&json!("limit"), &json!("error code: 429"))
        );
        // A cause that was given stays; without an output there is none to find.
        let mut given = json!({"cause":"stopped","stderr_tail":"error code: 429","exit":1});
        complete(given.as_object_mut().unwrap());
        assert_eq!(given["cause"], "stopped");
        let mut bare = json!({"exit":0});
        complete(bare.as_object_mut().unwrap());
        assert_eq!(bare, json!({"exit":0}));
    }

    #[test]
    fn changed_files_are_counted_once() {
        let was = BTreeMap::from([(1, 1), (2, 1), (3, 1)]);
        let now = BTreeMap::from([(1, 1), (2, 2), (4, 1)]);
        assert_eq!(changed(&was, &now), 3);
        assert_eq!(changed(&was, &was), 0);
    }

    /// What a run leaves is read from its own files; nothing is started.
    #[test]
    fn a_record_holds_what_explains_the_run_and_no_secret() {
        let root = crate::scratch::test_dir("run-record");
        let logs = root.join("logs");
        std::fs::create_dir(&logs).unwrap();
        std::fs::write(
            logs.join("stdout.log"),
            "model: gpt-x\nreasoning effort: low\n",
        )
        .unwrap();
        let long = "x".repeat(3 * TAIL);
        let refused = "a tool required the permission that headless mode cannot prompt for, so it was auto-denied";
        std::fs::write(
            logs.join("stderr.log"),
            format!("{long}\nAPI_KEY=hunter2\n{refused}\n"),
        )
        .unwrap();
        let req = RunRequest {
            agent: "Codex".into(),
            task: "T1::P".into(),
            run_id: "r".into(),
            log_dir: logs.clone(),
            prompt: Some("brief.md".into()),
            accept: None,
            limits: crate::run::watchdog::Limits::lookup("code", "small").unwrap(),
            timeout: None,
            program: "codex".into(),
            args: ["exec", "-m", "gpt-y", "--api-key", "hunter2", "do\nthis"]
                .map(Into::into)
                .to_vec(),
            error_patterns: vec![],
            stdin: crate::run::Input::Null,
            stop_on_tui: false,
        };
        let out = RunOutcome {
            exit_code: 0,
            first_output_ms: Some(7),
            spawn_failed: false,
            stalled: false,
            acceptance: None,
            timed_out: false,
            stopped: false,
            tui: false,
            browser: false,
            asleep: false,
        };
        let files = BTreeMap::from([(1, 1)]);
        let seen = Seen {
            before: Some(files.clone()),
            after: Some(files),
            ..Default::default()
        };
        save(&logs, &of(&req, &root, &out, &seen));
        let r = load(&logs).unwrap();
        for (key, value) in [
            ("model_asked", json!("gpt-y")),
            ("model_used", json!("gpt-x")),
            ("effort_used", json!("low")),
            ("cli", json!("codex")),
            ("exit", json!(0)),
            ("first_output_ms", json!(7)),
            ("files_changed", json!(0)),
            ("prompt", json!({"path": "brief.md"})),
            ("cause", json!("permission")),
            ("cause_line", json!(refused)),
        ] {
            assert_eq!(r[key], value, "{key}");
        }
        let len = |n: &str| std::fs::metadata(logs.join(n)).unwrap().len();
        assert_eq!(r["output_bytes"], len("stdout.log") + len("stderr.log"));
        assert!(r["stderr_tail"].as_str().unwrap().len() <= TAIL);
        assert!(
            r["stderr_tail"]
                .as_str()
                .unwrap()
                .ends_with(&format!("{refused}\n"))
        );
        assert!(!r.to_string().contains("hunter2") && !r.to_string().contains("this"));
        let mut out = out;
        out.exit_code = 1;
        let mut seen = seen;
        std::fs::write(
            logs.join("stderr.log"),
            "stream disconnected before completion",
        )
        .unwrap();
        assert_ne!(of(&req, &root, &out, &seen)["cause"], "interrupted");
        seen.resumed = true;
        assert_eq!(of(&req, &root, &out, &seen)["cause"], "interrupted");
        std::fs::write(logs.join("stderr.log"), "compiler error").unwrap();
        assert_ne!(of(&req, &root, &out, &seen)["cause"], "interrupted");
        seen.lost = true;
        assert_eq!(of(&req, &root, &out, &seen)["cause"], "lost");
        // A command that never started says so.
        let seen = Seen {
            spawn_error: Some("cannot start codex".into()),
            ..Default::default()
        };
        let r = of(&req, &root, &out, &seen);
        assert_eq!(
            (&r["cause"], &r["cause_line"]),
            (&json!("setup"), &json!("cannot start codex"))
        );
    }
}
