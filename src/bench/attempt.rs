// SPDX-License-Identifier: BSD-3-Clause
//! One attempt at a task: its files and prompt, the verdict on its answer and
//! what it cost.
use super::*;

/// The file an attempt at `task` writes its answer to.
pub(super) fn answer_file(role: &str, task: &Value) -> io::Result<&'static str> {
    match role {
        _ if reviewer::supports(role) => Ok(reviewer::FILE),
        "tester" => Ok(tester::language(task)?.file),
        _ => solution(task),
    }
}

/// The attempt was ended from outside, not by a time limit or a failed start.
pub(super) fn ended_by_stop(out: &RunOutcome) -> bool {
    out.stopped && !out.stalled && !out.spawn_failed
}

/// An attempt whose files are written and whose prompt is ready.
pub(super) struct Work<'a> {
    cfg: &'a Config,
    task: &'a Value,
    role: &'static str,
    pub(super) file: &'static str,
    run_id: String,
    logs: PathBuf,
    pub(super) dir: Scratch,
    /// The answer's file as the agent finds it.
    snapshot: &'a str,
    /// The task's other files, by name.
    extras: Vec<(String, String)>,
    /// The test the agent can see and run.
    example: Option<(&'static str, String)>,
    pub(super) prompt: String,
    /// What is known of the attempt before it runs.
    pub(super) metadata: Value,
}

/// The verdict on an ended attempt.
pub(super) struct Verdict {
    pub(super) pass: bool,
    /// Why the attempt does not count, if it does not.
    pub(super) harness: Option<&'static str>,
    cause: &'static str,
    cause_line: String,
    pub(super) unchanged: bool,
    /// Files outside the task were touched.
    pub(super) scope: bool,
    pub(super) test_only: bool,
    review: Option<Value>,
}

/// The tokens and dollars of an ended attempt.
pub(super) struct Spend {
    log: CliSpend,
    /// Tokens in and out, both from one source.
    counts: Option<(u64, u64)>,
    tokens: Option<u64>,
    output_tokens: Option<u64>,
    usd: Option<f64>,
    usd_source: Option<&'static str>,
}

impl<'a> Work<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare(
        cfg: &'a Config,
        task: &'a Value,
        role: &'static str,
        file: &'static str,
        template: Option<&str>,
        trial: usize,
        run_id: String,
        logs: PathBuf,
    ) -> io::Result<Self> {
        let testing = role == "tester";
        fs::create_dir(&logs)?;
        let dir = Scratch::named(&run_id)?;
        let snapshot = match role {
            _ if reviewer::supports(role) => "",
            "tester" => tester::language(task)?.start,
            _ => task["snapshot"].as_str().ok_or_else(invalid)?,
        };
        fs::write(dir.join(file), snapshot)?;
        let mut extras = extra_files(task);
        if testing && let Some(runner) = tester::language(task)?.runner(task)? {
            extras.push(runner);
        }
        for (n, text) in &extras {
            fs::write(dir.join(n), text)?;
        }
        let visible_test = cfg.prompt_sweep.is_none_or(|(s, _)| s.visible_test);
        // The tester's read-only input is the correct implementation.
        let example = if testing {
            Some((
                solution(task)?,
                task["correct"].as_str().ok_or_else(invalid)?.to_owned(),
            ))
        } else if visible_test {
            example_test(task)
        } else {
            None
        };
        if let Some((name, text)) = &example {
            fs::write(dir.join(name), text)?;
        }
        if visible_test && let Some((n, body)) = test_script(file) {
            fs::write(logs.join(n), body)?;
        }
        if let Some(c) = &cfg.context
            && c.needs_git()
            && cfg.program.is_none()
        {
            git_snapshot(&dir)?;
        }
        let mut prompt = match cfg.prompt_sweep {
            Some((setting, window)) => sweep_prompt(task, setting, window)?,
            None => attempt_prompt(task, file, template, &dir)?,
        };
        if cfg.program.is_none() && matches!(cfg.agent.as_str(), "Grok" | "Gemini-AG") {
            prompt.push_str("\nUse file tools to read and edit. Any other shell command ends the run. Do not wrap commands in PowerShell if blocks.");
            if example.is_some() {
                for cmd in test_commands(file, &logs) {
                    prompt.push_str(&format!("\nAllowed: {cmd}\nAllowed: {cmd}; echo EXIT:$?"));
                }
            }
        }
        fs::write(logs.join("prompt.md"), &prompt)?;
        let metadata = json!({
            "task":task["id"], "role":role, "trial":trial, "run_id":run_id,
            "language":task["language"], "skill":task["skill"], "size":task["size"],
            "prompt_sweep":cfg.prompt_sweep.map(|(s,_)|s),
            "prompt_bytes":prompt.len(),
        });
        Ok(Self {
            cfg,
            task,
            role,
            file,
            run_id,
            logs,
            dir,
            snapshot,
            extras,
            example,
            prompt,
            metadata,
        })
    }

    /// The supervised run of this attempt.
    pub(super) fn request(&self, rating: bool) -> io::Result<RunRequest> {
        let cfg = self.cfg;
        let testing = self.role == "tester";
        let prompt_file = self.logs.join("prompt.md");
        let extra_names: Vec<String> = self.extras.iter().map(|(n, _)| n.clone()).collect();
        // Large prompts exceed both Windows' command line limit and
        // Linux's single-argument limit. Codex accepts '-' on stdin.
        let via_file = cfg.prompt_sweep.is_some() && cfg.agent == "Codex" && cfg.program.is_none();
        let (program, mut args) = match &cfg.program {
            Some(p) => {
                let mut args = cfg.args.clone();
                args.push(OsString::from(&self.prompt));
                (p.clone(), args)
            }
            None => headless(
                &cfg.agent,
                &cfg.model,
                &Launch {
                    prompt: if via_file { "-" } else { &self.prompt },
                    prompt_file: &prompt_file,
                    work: &self.dir,
                    logs: &self.logs,
                    file: if self.example.is_none()
                        && matches!(cfg.agent.as_str(), "Grok" | "Gemini-AG")
                    {
                        ""
                    } else {
                        self.file
                    },
                    timeout: cfg.timeout,
                    settings: cfg.settings.as_deref(),
                    extra: if testing { &[] } else { &extra_names },
                    context: cfg.context.as_ref().map(|c| {
                        let shown = self.example.as_ref().map(|e| e.0);
                        (c, extra_names.as_slice(), shown)
                    }),
                },
                // Aider's auto-test would give the model a retry.
                cfg.prompt_sweep.is_none() && (!rating || testing || self.example.is_some()),
                rating,
            )
            .ok_or_else(invalid)?,
        };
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
        let kind = if reviewer::supports(self.role) {
            "review"
        } else {
            "code"
        };
        Ok(RunRequest {
            agent: cfg.agent.clone(),
            task: self.task["id"].as_str().ok_or_else(invalid)?.into(),
            run_id: self.run_id.clone(),
            log_dir: self.logs.clone(),
            prompt: via_file.then_some(prompt_file),
            accept: None,
            limits: Limits::lookup(kind, "small").unwrap(),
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
        })
    }

    /// Did the agent touch anything but its answer, the task's files and what
    /// running the visible test leaves behind?
    fn out_of_scope(
        &self,
        source: Option<&str>,
        extras: &[(String, Option<String>)],
    ) -> io::Result<bool> {
        // The visible test unchanged is allowed (running it is the
        // point); an edit to it is not.
        let test_edited = self
            .example
            .as_ref()
            .is_some_and(|(n, text)| bounded(&self.dir.join(n)).ok().as_deref() != Some(text));
        let visible = self.example.as_ref().map(|(n, _)| *n);
        let other_file = fs::read_dir(&self.dir)?.any(|e| {
            e.map_or(true, |e| {
                let name = e.file_name();
                let is_file = e.file_type().is_ok_and(|t| t.is_file());
                name != self.file
                    && !(is_file && extras.iter().any(|(n, _)| name == n.as_str()))
                    && !(is_file && (name == "usage.json" || visible.is_some_and(|v| name == v)))
                    && !by_product(&name.to_string_lossy())
            })
        });
        Ok(other_file
            || source.is_none()
            || extras.iter().any(|(_, c)| c.is_none())
            || (self.role == "tester" && !self.same_extras(extras))
            || test_edited)
    }

    fn same_extras(&self, now: &[(String, Option<String>)]) -> bool {
        now.iter()
            .zip(&self.extras)
            .all(|((_, now), (_, was))| now.as_deref() == Some(was.as_str()))
    }

    /// Read the answer and grade it. None when the user stopped the pass
    /// while the checks ran.
    pub(super) fn judge(
        &self,
        out: &RunOutcome,
        rating: bool,
        check: &mut dyn FnMut(&Path, &Value, &str) -> io::Result<bool>,
    ) -> io::Result<Option<Verdict>> {
        let reviewing = reviewer::supports(self.role);
        let source = bounded(&self.dir.join(self.file)).ok();
        let extras: Vec<(String, Option<String>)> = self
            .extras
            .iter()
            .map(|(n, _)| (n.clone(), bounded(&self.dir.join(n)).ok()))
            .collect();
        let unchanged = source.as_deref() == Some(self.snapshot) && self.same_extras(&extras);
        let harness = if ended_by_stop(out) {
            Some("stopped")
        } else {
            harness_error(out, &self.logs, rating || unchanged)
        };
        let scope = self.out_of_scope(source.as_deref(), &extras)?;
        let (cause, cause_line) = attempt_cause(out, &self.logs, unchanged, reviewing);
        let harness = match harness {
            None | Some("cli" | "timeout" | "provider") if cause == "permission" => {
                Some("permission")
            }
            other => other,
        };
        // Keep the original submission, including any unit tests.
        if let Some(src) = &source {
            fs::write(self.logs.join(format!("final-{}", self.file)), src)?;
        }
        let mut verdict = Verdict {
            pass: false,
            harness,
            cause,
            cause_line,
            unchanged,
            scope,
            test_only: false,
            review: None,
        };
        let code = source.as_deref().unwrap_or_default();
        if !reviewing {
            if !self.grade_code(code, &extras, &mut verdict, check)? {
                return Ok(None);
            }
        } else if harness.is_none() {
            let score = reviewer::grade(self.task, code)?;
            verdict.pass = !scope && reviewer::passes(&score);
            verdict.review = Some(score);
        }
        if !verdict.pass && matches!(verdict.harness, None | Some("cli")) {
            verdict.harness = lost_to(cause, unchanged).or(verdict.harness);
        }
        Ok(Some(verdict))
    }

    /// Run the checks on code that may count. False when the user stopped
    /// the pass meanwhile.
    fn grade_code(
        &self,
        code: &str,
        extras: &[(String, Option<String>)],
        verdict: &mut Verdict,
        check: &mut dyn FnMut(&Path, &Value, &str) -> io::Result<bool>,
    ) -> io::Result<bool> {
        let testing = self.role == "tester";
        let rust = !testing && self.task["language"] == "rust";
        let mut rejected = false;
        let mut prepare = |src: &str| {
            if rust {
                rust_answer::strip(src).unwrap_or_else(|| {
                    rejected = true;
                    String::new()
                })
            } else {
                src.to_owned()
            }
        };
        let code = prepare(code);
        let extras: Vec<_> = extras
            .iter()
            .map(|(n, c)| (n, c.as_deref().map(&mut prepare)))
            .collect();
        verdict.test_only = rejected
            || (!rust
                && !testing
                && std::iter::once(code.as_str())
                    .chain(extras.iter().filter_map(|(_, c)| c.as_deref()))
                    .any(test_specific));
        if verdict.harness.is_some() || verdict.scope || verdict.test_only {
            return Ok(true);
        }
        let mut graded = self.task.clone();
        if !extras.is_empty() {
            graded["current_files"] = json!(
                extras
                    .iter()
                    .map(|(n, c)| (n.to_string(), json!(c)))
                    .collect::<serde_json::Map<_, _>>()
            );
        }
        match check(&self.logs, &graded, &code) {
            Ok(pass) => verdict.pass = pass,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Ok(false),
            Err(e) => {
                fs::write(self.logs.join("grader.error"), e.to_string())?;
                verdict.harness = Some(if e.to_string().starts_with(TEST_CMD_VOID) {
                    "test_cmd"
                } else {
                    "grader"
                });
            }
        }
        Ok(true)
    }

    /// What the attempt cost, by its usage file, the agent's session files or
    /// its own output.
    pub(super) fn spend(&self, rating: bool, began: chrono::DateTime<chrono::Utc>) -> Spend {
        let cfg = self.cfg;
        let usage = bounded(&self.dir.join("usage.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or_default();
        // No usage file: Codex's own session files (real CLI runs only).
        // Concurrent calls overlap in time. Session-wide totals would
        // attribute other attempts' tokens to this one.
        let sessions =
            (!rating && usage.is_null() && cfg.program.is_none() && cfg.agent == "Codex")
                .then(|| {
                    let home = crate::sessions::Codex::home().ok()?;
                    crate::sessions::session_spend(
                        &crate::sessions::Codex,
                        &home,
                        began,
                        crate::clock::now(),
                    )
                })
                .flatten();
        let log = cli_spend(&self.logs);
        // Never combine partial counts from different reporting sources.
        let reported_out = usage["output_tokens"].as_u64();
        let split = |(total, out): (u64, u64)| total.checked_sub(out).map(|input| (input, out));
        let counts = usage["input_tokens"]
            .as_u64()
            .zip(reported_out)
            .or_else(|| usage["tokens"].as_u64().zip(reported_out).and_then(split))
            .or_else(|| sessions.and_then(split))
            .or(log.tokens_in.zip(log.tokens_out));
        let (usd, usd_source) = attempt_usd(
            usage["usd"].as_f64().filter(|n| *n >= 0.),
            log.usd,
            counts,
            cfg.price,
        );
        Spend {
            counts,
            tokens: counts
                .and_then(|(i, o)| i.checked_add(o))
                .or_else(|| usage["tokens"].as_u64()),
            output_tokens: counts.map(|c| c.1).or(reported_out).or(log.tokens_out),
            usd,
            usd_source,
            log,
        }
    }

    /// The attempt as the result keeps it.
    pub(super) fn record(
        self,
        out: &RunOutcome,
        verdict: &Verdict,
        spend: &Spend,
        took: Duration,
    ) -> Value {
        let (first, speed) = telemetry(&self.logs, &self.run_id);
        let log = &spend.log;
        let mut attempt = json!({
            "cause": verdict.cause,
            "cause_line": crate::secrets::blank(&verdict.cause_line),
            "review":verdict.review, "effort": self.cfg.effort,
            "context": self.cfg.context.as_ref().map(crate::prompt::context::Setting::spec),
            "empty_diff": verdict.unchanged,
            "edit_format_error": log.edit_format_error,
            "pass": verdict.pass,
            "harness": verdict.harness,
            "exit": out.exit_code,
            "timeout": out.timed_out,
            "stall": out.stalled,
            "outside_scope": verdict.scope,
            "test_only": verdict.test_only,
            "wall_minutes": took.as_secs_f64()/60.,
            "first_output_ms": first,
            "tokens": spend.tokens,
            "output_tokens": spend.output_tokens,
            "usd": spend.usd,
            "cost_status": if spend.usd.is_some() {"known"} else {"cost not known"},
            "usd_source": spend.usd_source,
            "usd_cli": log.usd,
            "tokens_in": spend.counts.map(|c|c.0).or(log.tokens_in),
            "backoff_s": log.backoff_s,
            "rate_limits": log.rate_limits,
            "output_tokens_s": speed
        });
        let mut metadata = self.metadata;
        attempt
            .as_object_mut()
            .unwrap()
            .append(metadata.as_object_mut().unwrap());
        attempt
    }
}

impl Spend {
    /// Say in the log how the attempt ended and what it cost.
    pub(super) fn log(&self, verdict: &Verdict, out: &RunOutcome, took: Duration) {
        if self.log.rate_limits > 0 {
            log::say(Level::Warn, "retry", || {
                format!(
                    "rate limits: {}, the program waited {:.1} s and tried again",
                    self.log.rate_limits, self.log.backoff_s
                )
            });
        }
        if self.usd.is_none() {
            log::say(Level::Warn, "cost", || "cost not known".into());
        }
        let came_to = || {
            format!(
                "{}, {}, {}",
                seconds(took),
                self.tokens
                    .map_or("tokens unknown".into(), |n| format!("{n} tokens")),
                self.usd
                    .map_or("cost not known".into(), |d| format!("${d:.4}")),
            )
        };
        match verdict.harness {
            Some(h) => log::say(Level::Error, h, || {
                format!("{}; {}", lost(h, out), came_to())
            }),
            None => log::say(
                Level::Info,
                if verdict.pass { "pass" } else { "fail" },
                came_to,
            ),
        }
    }
}
