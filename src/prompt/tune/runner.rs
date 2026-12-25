// SPDX-License-Identifier: BSD-3-Clause
//! Who dispatches a calibration: the benchmark itself, or a fake in tests.
use super::*;

/// Dispatches one calibration pass: a tier's own set with one template,
/// returning the `aeon bench run` result document (`attempts[]`, each with
/// `task`, `trial`, `pass`, `harness`, `usd`).
pub trait Runner {
    /// All independent trials for a single role and prompt cell.
    fn calibrate_prompt(
        &mut self,
        _agent: &str,
        _model: &str,
        _role: &str,
        _setting: crate::prompt::sweep::Setting,
        _window: usize,
    ) -> io::Result<Value> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "runner has no prompt sweep",
        ))
    }
    fn calibrate(&mut self, agent: &str, model: &str, template: &str) -> io::Result<Value>;
    /// Dollars left under the cap for the next `calibrate` (checked by the
    /// runner after every attempt); None when uncapped.
    fn set_budget(&mut self, _usd: Option<f64>) {}
    /// Checks before attempt 1 with no model call (CLI found, login or key
    /// present, compilers present); Err stops the pass before any launch.
    fn preflight(&self, _agent: &str, _model: &str) -> io::Result<()> {
        Ok(())
    }
    /// One pass at an effort level over every tier's set (the effort sweep).
    fn calibrate_effort(
        &mut self,
        agent: &str,
        _model: &str,
        _template: &str,
        _effort: &str,
    ) -> io::Result<Value> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("{agent}: this runner has no effort setting"),
        ))
    }
    /// One trial of `tier`'s set under one context setting (the context
    /// sweep; trial number `trial`).
    fn calibrate_context(
        &mut self,
        agent: &str,
        _model: &str,
        _template: &str,
        _tier: Tier,
        _setting: &crate::prompt::context::Setting,
        _trial: usize,
    ) -> io::Result<Value> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("{agent}: this runner has no context setting"),
        ))
    }
}

/// Per-task timeout of a calibration attempt, seconds.
pub const CALIBRATION_TIMEOUT_S: u64 = 600;

/// The real runner: `aeon bench run --suite S --template ID --trials 3` for
/// each suite of the template's tier set (`bench::tier_suites`), the
/// attempts joined in one document. A suite without a recorded verify is
/// refused before anything launches.
pub struct BenchRunner {
    pub root: PathBuf,
    /// `--pace N` for the bench runs: at most N attempt starts a minute.
    pub pace: Option<f64>,
    /// Dollars left under the cap (see [`Runner::set_budget`]).
    pub budget: Option<f64>,
}

/// The aider model settings of `agent`, when there are any:
/// `config/aider-<slug>.model.settings.yml` in the state folder, else the
/// same file under `tools/`, where older set-ups keep it.
pub fn model_settings(root: &Path, agent: &str) -> Option<PathBuf> {
    let slug = agent.strip_suffix("-OR")?.to_lowercase();
    let name = format!("aider-{slug}.model.settings.yml");
    [
        crate::store::config(root, &name),
        root.join("tools").join(&name),
    ]
    .into_iter()
    .find(|f| f.is_file())
}

/// A model's price in `config/models.json` (`<host>.prices[model]` =
/// `[in, out]` dollars per million tokens), for attempts whose CLI prints
/// tokens but no cost.
pub fn model_price(root: &Path, model: &str) -> Option<(f64, f64)> {
    let doc: Value = serde_json::from_str(
        &read_text(
            &crate::store::config_dir(root).join("models.json"),
            STATE_MAX,
        )
        .ok()?,
    )
    .ok()?;
    let bare = model.strip_prefix("openrouter/").unwrap_or(model);
    doc.as_object()?.values().find_map(|host| {
        let p = host["prices"].get(model).or(host["prices"].get(bare))?;
        let n = |i: usize| p[i].as_f64().filter(|v| v.is_finite() && *v >= 0.0);
        Some((n(0)?, n(1)?))
    })
}

/// The `bench run` arguments of one calibration suite.
pub fn bench_args(
    root: &Path,
    agent: &str,
    model: &str,
    suite: &str,
    template: &str,
) -> Vec<OsString> {
    let trials = crate::bench::CALIBRATION_TRIALS.to_string();
    let timeout = CALIBRATION_TIMEOUT_S.to_string();
    let args = [
        "run",
        "--agent",
        agent,
        "--model",
        model,
        "--suite",
        suite,
        "--template",
        template,
        "--trials",
        &trials,
        "--timeout",
        &timeout,
        "--root",
    ];
    let mut v: Vec<OsString> = args.iter().map(OsString::from).collect();
    v.push(crate::store::calibration(root).into_os_string());
    v
}

impl BenchRunner {
    pub(in crate::prompt) fn run_suites(
        &self,
        (agent, model): (&str, &str),
        template: &str,
        suites: &[&str],
        effort: Option<&str>,
        context: Option<(&crate::prompt::context::Setting, usize)>,
        mut run: impl FnMut(Vec<OsString>) -> io::Result<Value>,
    ) -> io::Result<Value> {
        for suite in suites {
            crate::bench::check_verified(suite)?;
        }
        let mut attempts: Vec<Value> = Vec::new();
        let mut hashes = serde_json::Map::new();
        let mut batches = vec![];
        let mut error = Value::Null;
        for suite in suites {
            if let Some(s) = crate::bench::suite(suite) {
                hashes.insert((*suite).to_owned(), json!(crate::bench::suite_hash(&s)));
            }
            let mut args = bench_args(&self.root, agent, model, suite, template);
            if let Some((c, trial)) = context {
                // One trial per call: the sweep's trial loop is outside.
                let i = args.iter().position(|a| a == "--trials").unwrap_or(0) + 1;
                args[i] = "1".into();
                args.extend([
                    OsString::from("--context"),
                    c.spec().into(),
                    OsString::from("--trial-index"),
                    trial.to_string().into(),
                ]);
            }
            if let Some(e) = effort {
                args.extend([OsString::from("--effort"), OsString::from(e)]);
            }
            if let Some((i, o)) = model_price(&self.root, model) {
                args.extend([OsString::from("--price"), format!("{i},{o}").into()]);
            }
            if let Some(p) = self.pace {
                args.extend([OsString::from("--pace"), p.to_string().into()]);
            }
            if let Some(f) = model_settings(&self.root, agent) {
                args.extend([OsString::from("--model-settings"), f.into_os_string()]);
            }
            if let Some(b) = self.budget {
                let spent: f64 = attempts
                    .iter()
                    .filter(|a| a["resumed"] != true)
                    .map(|a: &Value| a["usd"].as_f64().unwrap_or(UNKNOWN_ATTEMPT_USD))
                    .sum();
                args.extend([
                    OsString::from("--max-usd"),
                    format!("{:.4}", (b - spent).max(0.0)).into(),
                ]);
            }
            // A pass stopped by an error resumes: its judged attempts are kept.
            let now = crate::clock::now().timestamp().max(0) as u64;
            if effort.is_none()
                && context.is_none()
                && !template.starts_with("sweep-")
                && let Some(dir) = resumable(
                    &crate::store::calibration(&self.root),
                    agent,
                    model,
                    suite,
                    template,
                    now,
                )
            {
                args.extend([OsString::from("--resume"), dir.into_os_string()]);
            }
            let doc = match run(args) {
                Ok(doc) => doc,
                Err(e) if !batches.is_empty() => {
                    error = json!(e.to_string());
                    break;
                }
                Err(e) => return Err(e),
            };
            attempts.extend(doc["attempts"].as_array().cloned().unwrap_or_default());
            error = doc["error"].clone();
            batches.push(doc);
            if !error.is_null() {
                break;
            }
        }
        Ok(
            json!({"suite": suites.join("+"), "role": batches.first().and_then(|b| b["role"].as_str()).unwrap_or("coder"), "hashes": hashes, "template": template,
                  "agent": agent, "model": model, "trials": crate::bench::CALIBRATION_TRIALS,
                  "effort": effort, "attempts": attempts, "batches": batches, "error":error}),
        )
    }
}

impl Runner for BenchRunner {
    fn calibrate_prompt(
        &mut self,
        agent: &str,
        model: &str,
        role: &str,
        setting: crate::prompt::sweep::Setting,
        window: usize,
    ) -> io::Result<Value> {
        self.run_suites(
            (agent, model),
            &setting.id(),
            crate::prompt::sweep::suites(role),
            None,
            None,
            |args| crate::bench::prompt_batch(args, setting, window),
        )
    }
    fn set_budget(&mut self, usd: Option<f64>) {
        self.budget = usd;
    }

    fn preflight(&self, agent: &str, model: &str) -> io::Result<()> {
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
            .unwrap_or_default();
        let env = |k: &str| std::env::var(k).ok();
        crate::bench::preflight(
            agent,
            model,
            &crate::bench::Probe {
                home: &home,
                env: &env,
                on_path: &crate::bench::on_path,
            },
        )
        .map_err(|m| io::Error::new(io::ErrorKind::NotFound, format!("preflight: {m}")))
    }

    fn calibrate(&mut self, agent: &str, model: &str, template: &str) -> io::Result<Value> {
        let tier = ab::tier_of_id(template).unwrap_or(Tier::T3);
        self.run_suites(
            (agent, model),
            template,
            crate::bench::tier_suites(tier),
            None,
            None,
            crate::bench::calibration_batch,
        )
    }

    fn calibrate_effort(
        &mut self,
        agent: &str,
        model: &str,
        template: &str,
        effort: &str,
    ) -> io::Result<Value> {
        // Every tier's set: the boundaries need tasks across the difficulty range.
        let suites: Vec<&str> = [Tier::T3, Tier::T2, Tier::T1]
            .iter()
            .flat_map(|t| crate::bench::tier_suites(*t).iter().copied())
            .collect();
        self.run_suites(
            (agent, model),
            template,
            &suites,
            Some(effort),
            None,
            crate::bench::calibration_batch,
        )
    }

    fn calibrate_context(
        &mut self,
        agent: &str,
        model: &str,
        template: &str,
        tier: Tier,
        setting: &crate::prompt::context::Setting,
        trial: usize,
    ) -> io::Result<Value> {
        self.run_suites(
            (agent, model),
            template,
            crate::bench::tier_suites(tier),
            None,
            Some((setting, trial)),
            crate::bench::calibration_batch,
        )
    }
}

/// The newest stopped bench pass (result.json with an `error`) of this
/// agent, model, suite and template from the last 24 h, to resume.
pub fn resumable(
    dir: &Path,
    agent: &str,
    model: &str,
    suite: &str,
    template: &str,
    now: u64,
) -> Option<PathBuf> {
    let mut best: Option<(u64, PathBuf)> = None;
    let strikes = crate::strike::Strikes::load(crate::strike::state_of(dir)).ok()?;
    for e in fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        let Ok(text) = crate::bench::bounded(&p.join("result.json")) else {
            continue;
        };
        let Ok(doc) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let ts = doc["timestamp"].as_u64().unwrap_or(0);
        if doc["agent"] == agent
            && !strikes.has(&e.file_name().to_string_lossy())
            && doc["model"] == model
            && doc["suite"] == suite
            && doc["template"] == template
            && doc["error"].is_string()
            // Only a pass on a fingerprinted harness that is not void resumes.
            && doc["harness"].is_object()
            && (doc["void"].is_null() || doc["void"] == false)
            && now.saturating_sub(ts) <= APPROVAL_TTL_S as u64
            && best.as_ref().is_none_or(|(t, _)| ts > *t)
        {
            best = Some((ts, p));
        }
    }
    best.map(|b| b.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aider_settings_come_from_the_config_folder_first() {
        let root = crate::bounded::scratch("aider-settings");
        let name = "aider-qwen.model.settings.yml";
        assert_eq!(model_settings(&root, "Qwen-OR"), None);
        for dir in ["tools", "config"] {
            fs::create_dir_all(root.join(dir)).unwrap();
            fs::write(root.join(dir).join(name), "").unwrap();
            let found = model_settings(&root, "Qwen-OR");
            assert_eq!(found, Some(root.join(dir).join(name)));
        }
        assert_eq!(model_settings(&root, "Qwen"), None);
    }
}
