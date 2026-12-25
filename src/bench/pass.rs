// SPDX-License-Identifier: BSD-3-Clause
//! A pass: the attempts of a suite, one after another.
use super::attempt::{self, Work, ended_by_stop};
use super::*;

/// The stopped pass in `dir`, with its attempts that do not count marked as
/// lost, so that they are run again.
pub(super) fn resumed(root: &Path, dir: &Path) -> io::Result<Value> {
    let mut doc = stored(&dir.join("result.json"))?;
    crate::strike::Strikes::load(crate::strike::state_of(root))?.mark(dir, &mut doc);
    Ok(doc)
}

/// The share of `--max-usd` from which the log warns.
pub(super) const NEAR_CAP: f64 = 0.8;

pub(super) fn yes_no(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

/// A program's own name: its folder may name the user.
pub(super) fn file_name(program: &OsStr) -> String {
    Path::new(program)
        .file_name()
        .unwrap_or(program)
        .to_string_lossy()
        .into_owned()
}

/// The time a pass paces its starts and measures its attempts by.
pub(super) trait Time {
    /// Time since a fixed moment; never goes back.
    fn now(&self) -> Duration;
    fn sleep(&self, wait: Duration);
}

/// The machine's monotonic time.
pub(super) struct Monotonic(pub(super) Instant);

impl Time for Monotonic {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
    fn sleep(&self, wait: Duration) {
        std::thread::sleep(wait);
    }
}

pub(super) fn batch(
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
pub(super) fn batch_timed(
    cfg: &Config,
    suite: &Value,
    now: Duration,
    time: &dyn Time,
    launch: impl FnMut(RunRequest, &Path) -> io::Result<RunOutcome>,
    check: impl FnMut(&Path, &Value, &str) -> io::Result<bool>,
) -> io::Result<Value> {
    log::pass(&cfg.agent, &cfg.model, cfg.effort.as_deref());
    let began = time.now();
    let done = attempts(cfg, suite, now, time, launch, check, false);
    log::pass_again();
    match &done {
        Err(e) => log::say(Level::Error, "aborted", || e.to_string()),
        Ok(d) if d["partial"] == true => log::say(Level::Error, "aborted", || {
            d["reason"].as_str().unwrap_or_default().into()
        }),
        Ok(d) if d["error"].is_string() => log::say(Level::Error, "void", || {
            d["error"].as_str().unwrap_or_default().into()
        }),
        Ok(d) => log::say(Level::Info, "end", || {
            totals(d, time.now().saturating_sub(began))
        }),
    }
    done
}

/// What a finished pass came to, for its log.
pub(super) fn totals(doc: &Value, took: Duration) -> String {
    let all: Vec<&Value> = doc["attempts"].as_array().into_iter().flatten().collect();
    let count = |f: &dyn Fn(&Value) -> bool| all.iter().filter(|a| f(a)).count();
    let lost = count(&|a| !a["harness"].is_null());
    let passed = count(&|a| a["harness"].is_null() && a["pass"] == true);
    let refused = count(&|a| a["harness"] == "permission");
    let unknown = count(&|a| a["usd"].is_null());
    let cost = if unknown > 0 {
        format!("cost not known for {unknown}")
    } else {
        let usd = all
            .iter()
            .filter_map(|a| a["usd"].as_f64())
            .fold(0., |sum, u| sum + u);
        format!("${usd:.4}")
    };
    format!(
        "{} trial{} per task, {passed} passed, {} failed, {lost} lost ({refused} lost: refused command), {}, {cost}",
        doc["trials"],
        if doc["trials"] == 1 { "" } else { "s" },
        all.len() - passed - lost,
        seconds(took),
    )
}

pub(super) fn seconds(t: Duration) -> String {
    format!("{:.1} s", t.as_secs_f64())
}

pub(super) fn all_unchanged(rows: &[Value]) -> bool {
    rows.len() > 1 && rows.iter().all(|a| a["empty_diff"] == true)
}

pub(super) fn pass_id(now: Duration) -> String {
    format!("bench-{}-{}", now.as_nanos(), std::process::id())
}

/// The attempts of a pass, one after another.
pub(super) fn attempts(
    cfg: &Config,
    suite: &Value,
    now: Duration,
    time: &dyn Time,
    mut launch: impl FnMut(RunRequest, &Path) -> io::Result<RunOutcome>,
    mut check: impl FnMut(&Path, &Value, &str) -> io::Result<bool>,
    rating: bool,
) -> io::Result<Value> {
    let mut pass = Pass::new(cfg, suite, now, time, rating)?;
    let resume = pass.resumable()?;
    fs::create_dir(&pass.dir)?;
    pass.log_settings();
    for task in suite["tasks"].as_array().ok_or_else(invalid)? {
        // Resolve inheritance once for the prompt and the injected grader.
        let mut task = task.clone();
        task["role"] = json!(pass.role);
        let name = task["id"].as_str().ok_or_else(invalid)?;
        let file = attempt::answer_file(pass.role, &task)?;
        for trial in cfg.first_trial..cfg.first_trial + cfg.trials {
            let run_id = format!("{}-{name}-{trial}", pass.id);
            let logs = pass.dir.join(&run_id);
            log::attempt(name, trial, cfg.first_trial + cfg.trials - 1, &logs);
            if pass.keep(resume, name, trial) {
                continue;
            }
            if tree::stopped() || cfg.root.join("STOP").try_exists()? {
                return pass.stop("benchmark stopped");
            }
            pass.log_retry(resume, name, trial);
            let step = time.now();
            let template = suite["template"].as_str();
            let work = Work::prepare(cfg, &task, pass.role, file, template, trial, run_id, logs)?;
            if let Some(why) = pass.run(work, step, &mut launch, &mut check)? {
                return pass.stop(&why);
            }
            // Interruption between attempts must not look like completion.
            pass.save(Some("pass interrupted"))?;
        }
    }
    pass.save(None)
}

/// What stays the same for every attempt of a pass, and what the attempts so
/// far came to.
struct Pass<'a> {
    cfg: &'a Config,
    suite: &'a Value,
    time: &'a dyn Time,
    rating: bool,
    role: &'static str,
    id: String,
    dir: PathBuf,
    header: Value,
    attempts: Vec<Value>,
    last_start: Option<Duration>,
    near_cap: bool,
    provider_run: usize,
    setup_run: usize,
}

impl<'a> Pass<'a> {
    fn new(
        cfg: &'a Config,
        suite: &'a Value,
        now: Duration,
        time: &'a dyn Time,
        rating: bool,
    ) -> io::Result<Self> {
        let role = suite_role(suite)?;
        let id = pass_id(now);
        fs::create_dir_all(&cfg.root)?;
        let dir = std::env::current_dir()?.join(&cfg.root).join(&id);
        // A rating runs isolated single items, never pooled as a suite. Avoid
        // launching an unsupervised CLI --version probe for each item.
        let fingerprint = if rating {
            Value::Null
        } else {
            harness_fingerprint(cfg)?
        };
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
            "host_id": crate::host::here(crate::strike::state_of(&cfg.root)),
            "trials": cfg.trials,
            "first_trial": cfg.first_trial,
            "answer_limit": cfg.answer_limit,
            "timeout_s": cfg.timeout.as_secs(),
            "effort": cfg.effort,
            "harness": fingerprint,
        });
        header["fingerprint"] = split_fingerprint(&header);
        Ok(Self {
            cfg,
            suite,
            time,
            rating,
            role,
            id,
            dir,
            header,
            attempts: vec![],
            last_start: None,
            near_cap: false,
            provider_run: 0,
            setup_run: 0,
        })
    }

    /// Write the result as it stands; `error` says why it is not complete.
    fn save(&self, error: Option<&str>) -> io::Result<Value> {
        let attempts = &self.attempts;
        let mut result = self.header.clone();
        result["partial"] = json!(error.is_some());
        result["reason"] = json!(error);
        result["error"] = json!(error);
        result["attempts"] = json!(attempts);
        result["refused_commands"] = json!(
            attempts
                .iter()
                .filter(|a| a["harness"] == "permission")
                .count()
        );
        if error.is_none() && self.role == "coder" && all_unchanged(attempts) {
            let why = "Likely setup problem: all attempts changed nothing. Check prompt delivery, working directory, edit permissions and text-only replies.";
            result["reason"] = json!(why);
            result["error"] = json!(why);
            // Tuning pools attempts across suites and skips harness losses.
            for a in result["attempts"].as_array_mut().unwrap() {
                if a["harness"].is_null() {
                    a["harness"] = json!("no_edits");
                }
            }
        }
        if reviewer::supports(self.role) {
            result["review"] = reviewer::summary(attempts);
        }
        // Apply authorship and ranking exclusions even to a checkpoint or
        // an interrupted pass, before any reader can see the result.
        if self.suite["suite"]
            .as_str()
            .is_some_and(|s| s.starts_with("own-"))
        {
            book::tag(&mut result, self.suite)?;
        }
        crate::files::replace(&self.dir.join("result.json"), result.to_string().as_bytes())?;
        Ok(result)
    }

    /// End the pass early. Tuning goes on with the part it has.
    fn stop(&self, why: &str) -> io::Result<Value> {
        let doc = self.save(Some(why))?;
        if self.cfg.tuning {
            Ok(doc)
        } else {
            Err(io::Error::other(why.to_owned()))
        }
    }

    /// The stopped pass to go on with, if it measured the same thing.
    fn resumable(&self) -> io::Result<Option<&'a Value>> {
        let cfg = self.cfg;
        // Do not relabel a resumed attempt with a different measurement.
        let resume = cfg.resume.as_ref().filter(|d| {
            d["agent"] == cfg.agent
                && d["model"] == cfg.model
                && d["suite"] == self.suite["suite"]
                && role(d).ok() == Some(self.role)
                && (d["void"].is_null() || d["void"] == false)
                && fingerprint_key(d) == fingerprint_key(&self.header)
        });
        if cfg.resume.is_some() && resume.is_none() && !cfg.tuning {
            return Err(wrong_words(
                "--resume: that pass had another agent, model, suite or setup",
            ));
        }
        Ok(resume)
    }

    fn log_settings(&self) {
        let (cfg, suite) = (self.cfg, self.suite);
        log::pass_folder(&self.dir);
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
                self.header["template"].as_str().unwrap_or("-"),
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
    }

    /// The attempts of the resumed pass at this task and trial.
    fn before<'b>(
        &self,
        resume: Option<&'b Value>,
        name: &'b str,
        trial: usize,
    ) -> impl Iterator<Item = &'b Value> + use<'b> {
        let same = self.role;
        resume
            .and_then(|d| d["attempts"].as_array())
            .into_iter()
            .flatten()
            .filter(move |a| a["task"] == name && a["trial"] == trial && role(a).ok() == Some(same))
    }

    /// A judged attempt of the stopped pass is kept, not run again.
    fn keep(&mut self, resume: Option<&Value>, name: &str, trial: usize) -> bool {
        let mut before = self.before(resume, name, trial);
        let Some(done) = before.find(|a| a["harness"].is_null()) else {
            return false;
        };
        log::say(Level::Info, "kept", || {
            let was = if done["pass"] == true { "pass" } else { "fail" };
            format!("{was} in the resumed pass")
        });
        let mut kept = done.clone();
        kept["role"] = json!(self.role);
        kept["resumed"] = json!(true);
        self.attempts.push(kept);
        true
    }

    fn log_retry(&self, resume: Option<&Value>, name: &str, trial: usize) {
        let mut before = self.before(resume, name, trial);
        if let Some(why) = before.find_map(|a| a["harness"].as_str()) {
            log::say(Level::Warn, "retry", || {
                format!("the resumed pass lost this attempt: {why}")
            });
        }
    }

    /// Wait until the pace allows another start.
    fn pace(&self) {
        let (Some(rpm), Some(last)) = (self.cfg.pace, self.last_start) else {
            return;
        };
        let gap = Duration::from_secs_f64(60.0 / rpm);
        if let Some(wait) = gap.checked_sub(self.time.now() - last) {
            if !wait.is_zero() {
                log::say(Level::Warn, "pacing", || {
                    format!("waiting {} for {rpm} starts a minute", seconds(wait))
                });
            }
            self.time.sleep(wait);
        }
    }

    /// Run a prepared attempt, judge it and note what it came to. The answer
    /// says why the pass stops here, if it does.
    fn run(
        &mut self,
        work: Work,
        step: Duration,
        launch: &mut dyn FnMut(RunRequest, &Path) -> io::Result<RunOutcome>,
        check: &mut dyn FnMut(&Path, &Value, &str) -> io::Result<bool>,
    ) -> io::Result<Option<String>> {
        let time = self.time;
        let request = work.request(self.rating)?;
        log::say(Level::Debug, "files", || {
            format!(
                "{} in the temp folder of the attempt's name, prompt.md of {} bytes",
                work.file,
                work.prompt.len()
            )
        });
        log::say(Level::Trace, "prepare", || {
            format!("took {}", seconds(time.now() - step))
        });
        self.pace();
        log::say(Level::Info, "start", || {
            format!("time limit {} s", self.cfg.timeout.as_secs())
        });
        log::say(Level::Trace, "process", || {
            format!(
                "starting {} with {} arguments",
                file_name(&request.program),
                request.args.len()
            )
        });
        let start = time.now();
        self.last_start = Some(start);
        let began = crate::clock::now();
        let out = match launch(request, &work.dir) {
            Ok(out) => out,
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                let mut attempt = work.metadata;
                attempt["pass"] = json!(false);
                attempt["timeout"] = json!(true);
                attempt["harness"] = json!("timeout");
                attempt["wall_minutes"] = json!((time.now() - start).as_secs_f64() / 60.0);
                self.attempts.push(attempt);
                log::say(Level::Error, "timeout", || {
                    format!("no result after {}", seconds(time.now() - start))
                });
                return Ok(Some("agent timeout".into()));
            }
            Err(e) => return Err(e),
        };
        let took = time.now() - start;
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
        let Some(verdict) = work.judge(&out, self.rating, check)? else {
            return Ok(Some("benchmark stopped".into()));
        };
        log::say(Level::Debug, "grading", || {
            format!(
                "{}, {} unchanged: {}, other files touched: {}, only for tests: {}",
                if verdict
                    .harness
                    .is_some_and(|h| h != "grader" && h != "test_cmd")
                {
                    "not graded"
                } else {
                    "graded"
                },
                work.file,
                yes_no(verdict.unchanged),
                yes_no(verdict.scope),
                yes_no(verdict.test_only),
            )
        });
        log::say(Level::Trace, "grading", || {
            format!("took {}", seconds(time.now() - step))
        });
        let spend = work.spend(self.rating, began);
        spend.log(&verdict, &out, took);
        self.attempts
            .push(work.record(&out, &verdict, &spend, took));
        Ok(self.stops_here(&out, verdict.harness))
    }

    /// The rules that end a pass, read after every attempt.
    fn stops_here(&mut self, out: &RunOutcome, harness: Option<&str>) -> Option<String> {
        self.provider_run = if harness == Some("provider") {
            self.provider_run + 1
        } else {
            0
        };
        self.setup_run = match harness {
            Some("setup" | "permission") => self.setup_run + 1,
            _ => 0,
        };
        if ended_by_stop(out) {
            return Some("agent stopped".into());
        }
        if self.cfg.tuning && out.timed_out {
            return Some("agent timeout".into());
        }
        if let Some(why) = self.over_cap() {
            return Some(why);
        }
        if harness == Some("browser") {
            return Some(
                "a browser or URL opener started in the run's process tree: the pass stops".into(),
            );
        }
        if self.setup_run >= crate::cause::IN_A_ROW {
            return Some(format!(
                "setup problem, {} attempts in a row: {}: the pass stops",
                self.setup_run,
                self.attempts[self.attempts.len() - 1]["cause_line"]
                    .as_str()
                    .unwrap_or_default()
            ));
        }
        (self.provider_run >= PROVIDER_ABORT).then(|| {
            format!(
                "{PROVIDER_ABORT} provider errors in a row (rate limit, quota, auth or server): the pass stops"
            )
        })
    }

    /// The spend cap. A reserve for an unknown cost never becomes a price.
    fn over_cap(&mut self) -> Option<String> {
        let cap = self.cfg.max_usd?;
        let unknown_charge = match self.cfg.price {
            Some((0., 0.)) => Some(0.),
            Some((_, price)) => self.cfg.answer_limit.map(|n| n as f64 * price / 1e6),
            None => None,
        };
        let Some(spent) = self
            .attempts
            .iter()
            .filter(|a| a["resumed"] != true)
            .map(|a| a["usd"].as_f64().or(unknown_charge))
            .sum::<Option<f64>>()
        else {
            return Some(
                "spend cap: cost not known, need --price and --answer-limit to reserve the maximum"
                    .into(),
            );
        };
        if spent >= cap {
            return Some(format!(
                "spend cap: {spent:.4} of {cap:.4} USD allocated including reserves, the pass stops"
            ));
        }
        if spent >= NEAR_CAP * cap && !std::mem::replace(&mut self.near_cap, true) {
            log::say(Level::Warn, "spend", || {
                format!("${spent:.4} of the ${cap} cap allocated including reserves")
            });
        }
        None
    }
}
