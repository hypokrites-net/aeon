// SPDX-License-Identifier: BSD-3-Clause
//! Prompt classes (task tags) and model tiers.
//! `aeon queue tag <task> --kind K [--scope S] [--context C] [--checkable X] [--root DIR]`
//! `aeon queue list [--agent X] [--root DIR] --json`

pub mod ab;
pub mod compile;
pub mod context;
pub mod effort;
pub mod pid;
pub mod sweep;
pub mod tags;
pub mod tiers;
pub mod tune;

#[cfg(test)]
mod tests;

use crate::names::agent_name;
use crate::{wrong_line, wrong_words};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use tags::Tags;
use tiers::Tier;

fn bad(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg.into())
}

/// The recorded task files a row may live in: the state dir's
/// tasks/<Agent>[.started].json (`aeon record file`).
fn queue_files(root: &Path) -> Vec<(String, PathBuf)> {
    let dir = crate::store::tasks(root);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out: Vec<(String, PathBuf)> = entries
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter_map(|n| {
            let stem = n.strip_suffix(".json")?;
            let agent = match stem.strip_suffix(".started") {
                Some(a) => a,
                None if stem.contains('.') => return None,
                None => stem,
            };
            (!matches!(agent, "needs" | "plan" | "routing"))
                .then(|| (agent.to_owned(), dir.join(&n)))
        })
        .collect();
    out.sort();
    out
}

fn read_list(path: &Path) -> io::Result<Vec<Value>> {
    let text = crate::bounded::read_text(path, crate::bounded::STATE_MAX)?;
    serde_json::from_str(&text).map_err(|e| bad(format!("{}: {e}", path.display())))
}

// A row's brief text travels in the recorded row (`brief_text`); Aeon opens
// no brief file, so a `brief` path names nothing it reads.
fn brief(row: &Value) -> &str {
    row["brief_text"].as_str().unwrap_or_default()
}

/// A row's tags: stored ones (validated), else inferred.
pub fn row_tags(row: &Value) -> Result<Tags, String> {
    match row.get("tags") {
        Some(t) if !t.is_null() => Tags::from_json(t),
        _ => Ok(tags::infer(row, brief(row))),
    }
}

/// Set tags on one task's row(s); unknown values are rejected before writing.
pub fn tag(root: &Path, task: &str, fields: &[(String, String)]) -> io::Result<Value> {
    if fields.is_empty() {
        return Err(bad(
            "queue tag needs at least one of --kind --scope --context --checkable",
        ));
    }
    let mut found = None;
    for (_, path) in queue_files(root) {
        let mut list = read_list(&path)?;
        let mut hit = false;
        for row in list.iter_mut().filter(|r| r["task"] == task) {
            let mut t = row_tags(row).map_err(bad)?;
            for (k, v) in fields {
                t.set(k, v).map_err(bad)?;
            }
            t.inferred = false;
            row["tags"] = t.to_json();
            found = Some(row.clone());
            hit = true;
        }
        if hit {
            let text = crate::canonical::to_string_pretty(&list)? + "\n";
            crate::files::replace(&path, text.as_bytes())?;
        }
    }
    found.ok_or_else(|| bad(format!("task {task} is in no queue")))
}

/// Each agent's tier, from the profile document (the agent·model with most runs).
pub fn agent_tiers(profile: &Value) -> BTreeMap<String, (Tier, Value)> {
    let mut out: BTreeMap<String, (u64, Tier, Value)> = BTreeMap::new();
    for p in profile["profiles"].as_array().into_iter().flatten() {
        let a = p["agent"].as_str().unwrap_or("").to_lowercase();
        let n = p["n"].as_u64().unwrap_or(0);
        let t = tiers::parse(p["tier"].as_str().unwrap_or(""));
        if out.get(&a).is_none_or(|(m, _, _)| n > *m) {
            out.insert(a, (n, t, p["model"].clone()));
        }
    }
    out.into_iter().map(|(a, (_, t, m))| (a, (t, m))).collect()
}

/// Every queue row with its tags, its agent's tier and whether the task is
/// too wide for that tier (`split_or_route_up`).
pub fn list(root: &Path, agent: Option<&str>, profile: &Value) -> io::Result<Value> {
    let tiers = agent_tiers(profile);
    let mut rows = Vec::new();
    for (queue, path) in queue_files(root) {
        if agent.is_some_and(|a| !agent_name(a).eq_ignore_ascii_case(&agent_name(&queue))) {
            continue;
        }
        for row in read_list(&path)? {
            let key = agent_name(&queue).to_lowercase();
            let (tier, model) = tiers.get(&key).cloned().unwrap_or((Tier::T3, Value::Null));
            let mut out = json!({
                "task": row["task"],
                "queue": queue,
                "tier": tier.name(),
                "model": model,
            });
            match row_tags(&row) {
                Ok(t) => {
                    out["split_or_route_up"] = json!(t.scope > tier.max_scope());
                    out["tags"] = t.to_json();
                }
                Err(e) => out["tags_error"] = json!(e),
            }
            rows.push(out);
        }
    }
    Ok(json!({"rows": rows}))
}

/// `aeon queue tag|list ...`
pub fn execute(args: Vec<OsString>) -> io::Result<String> {
    let mut it = args.into_iter().map(|a| a.to_string_lossy().into_owned());
    let cmd = it.next().ok_or_else(wrong_line)?;
    let (mut root, mut agent, mut json_flag, mut task) =
        (crate::store::default_root(), None, false, None);
    let mut fields = Vec::new();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--root" => root = it.next().ok_or_else(wrong_line)?.into(),
            "--agent" => agent = Some(it.next().ok_or_else(wrong_line)?),
            "--json" => json_flag = true,
            "--kind" | "--scope" | "--context" | "--checkable" => {
                let v = it.next().ok_or_else(wrong_line)?;
                fields.push((a[2..].to_owned(), v));
            }
            s if !s.starts_with("--") && task.is_none() => task = Some(a),
            _ => return Err(wrong_line()),
        }
    }
    match (cmd.as_str(), task) {
        ("tag", Some(t)) => Ok(crate::canonical::to_string_pretty(&tag(
            &root, &t, &fields,
        )?)?),
        ("list", None) if json_flag => {
            let inp = crate::profile::Inputs {
                ledger: crate::store::ledger_dir(&root),
                benchmarks: crate::store::benchmarks(&root),
            };
            let profile = crate::profile::build(&inp, None)?;
            Ok(crate::canonical::to_string_pretty(&list(
                &root,
                agent.as_deref(),
                &profile,
            )?)?)
        }
        _ => Err(wrong_line()),
    }
}

/// `aeon prompt compile TASK [--tier T1|T2|T3] [--level 0-10] [--repo DIR] [--root DIR] [--json]`.
/// Returns the output and the exit code (2 = refused with split/route-up advice).
pub fn execute_prompt(args: Vec<OsString>) -> io::Result<(String, i32)> {
    let mut it = args.into_iter().map(|a| a.to_string_lossy().into_owned());
    match it.next().as_deref() {
        Some("compile") => {}
        Some("tune-step") => return Ok((execute_tune(it.collect())?, 0)),
        Some(sub @ ("ab" | "set" | "select")) => {
            let sub = sub.to_owned();
            return execute_ab(&sub, it.collect());
        }
        _ => return Err(wrong_line()),
    }
    let (mut root, mut repo, mut tier, mut level, mut json_flag, mut task) = (
        crate::store::default_root(),
        None::<PathBuf>,
        None,
        None,
        false,
        None,
    );
    let mut template = None::<String>;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--root" => root = it.next().ok_or_else(wrong_line)?.into(),
            "--template" => template = Some(it.next().ok_or_else(wrong_line)?),
            "--repo" => repo = Some(it.next().ok_or_else(wrong_line)?.into()),
            "--tier" => {
                tier = Some(match it.next().as_deref() {
                    Some("T1") => Tier::T1,
                    Some("T2") => Tier::T2,
                    Some("T3") => Tier::T3,
                    _ => return Err(wrong_words("--tier must be T1, T2 or T3")),
                })
            }
            "--level" => {
                let v = it
                    .next()
                    .and_then(|v| v.parse::<u8>().ok())
                    .filter(|v| *v <= 10);
                level = Some(v.ok_or_else(|| wrong_words("--level must be 0-10"))?);
            }
            "--json" => json_flag = true,
            s if !s.starts_with("--") && task.is_none() => task = Some(a),
            _ => return Err(wrong_line()),
        }
    }
    let task = task.ok_or_else(wrong_line)?;
    let (queue, row) =
        find_row(&root, &task)?.ok_or_else(|| bad(format!("task {task} is in no queue")))?;
    let tags = row_tags(&row).map_err(bad)?;
    let tier = match (tier, level) {
        (Some(t), _) => t,
        (None, Some(l)) => compile::tier_for_level(l),
        (None, None) => {
            let inp = crate::profile::Inputs {
                ledger: crate::store::ledger_dir(&root),
                benchmarks: crate::store::benchmarks(&root),
            };
            let key = agent_name(&queue).to_lowercase();
            agent_tiers(&crate::profile::build(&inp, None)?)
                .get(&key)
                .map_or(Tier::T3, |(t, _)| *t)
        }
    };
    if let Some(t) = &template
        && ab::template_by_id(t).is_none_or(|x| x.tier != tier)
    {
        return Err(bad(format!(
            "template {t} is not a {} template",
            tier.name()
        )));
    }
    let template = match template {
        Some(t) => Some(t),
        None => {
            // The A/B selection for the queue's agent (its newest model).
            let agent = agent_name(&queue);
            let state = ab::load_state(&root)?;
            let model = match state["agents"][&agent]["model"].as_str() {
                Some(m) => m.to_owned(),
                None => ab::stats(&ab::read_ledger(&root)?)
                    .into_keys()
                    .find(|(a, _)| *a == agent)
                    .map_or_else(String::new, |(_, m)| m),
            };
            Some(ab::choose(&state, &agent, &model, tier, &task).0)
        }
    };
    match compile::compile(&compile::Request {
        task: &task,
        row: &row,
        brief: brief(&row),
        tags: &tags,
        tier,
        level,
        repo: repo.as_deref(),
        template: template.as_deref(),
    }) {
        Ok(doc) if json_flag => Ok((crate::canonical::to_string_pretty(&doc)?, 0)),
        Ok(doc) => Ok((doc["prompt"].as_str().unwrap_or("").to_owned(), 0)),
        Err(doc) => Ok((crate::canonical::to_string_pretty(&doc)?, 2)),
    }
}

/// The queue and row of `task`, if any queue holds it.
pub(crate) fn find_row(root: &Path, task: &str) -> io::Result<Option<(String, Value)>> {
    for (queue, path) in queue_files(root) {
        if let Some(r) = read_list(&path)?.into_iter().find(|r| r["task"] == task) {
            return Ok(Some((queue, r)));
        }
    }
    Ok(None)
}

/// The scaffolding level dispatch compiles at for agent·model: a frozen
/// level (the model's, then the agent's), else the PID's, else the
/// zero-data default (T3).
pub fn dispatch_level(state: &Value, agent: &str, model: &str) -> u8 {
    let a = &state["agents"][agent];
    if let Some(l) = pid::frozen_level(a, model) {
        return l;
    }
    let p = &a["pid"][model];
    if p.is_object() {
        pid::Pid::from_json(p).level
    } else {
        pid::Pid::default().level
    }
}

/// `prompt select`: what one run gets.
struct Select {
    root: PathBuf,
    agent: String,
    model: String,
    task: Option<String>,
    run_id: Option<String>,
    prompt_out: Option<PathBuf>,
    repo: Option<PathBuf>,
}

/// The template, tier and level picked for a run, and whether the prompt was
/// written with them. Without a written prompt they are advice only.
struct Answer {
    tier: Tier,
    template: String,
    level: u8,
    why: &'static str,
    class: Option<String>,
    applied: bool,
    refused: Option<Value>,
    probation: Option<Value>,
    context: Option<Value>,
}

impl Select {
    fn answer(&self, now: &str) -> io::Result<Answer> {
        let Self {
            root, agent, model, ..
        } = self;
        let inp = crate::profile::Inputs {
            ledger: crate::store::ledger_dir(root),
            benchmarks: crate::store::benchmarks(root),
        };
        let measured = ab::measured_tier(&crate::profile::build(&inp, None)?, agent, Some(model));
        // The arm is drawn from the run id; without one, from the task
        // and the time.
        let run_id = self
            .run_id
            .clone()
            .unwrap_or_else(|| format!("{}|{now}", self.task.as_deref().unwrap_or("")));
        let (tier, template, why) = ab::select_run(root, agent, model, measured, now, &run_id)?;
        let _state_lock = ab::lock_state(root)?;
        let mut state = ab::load_state(root)?;
        // The context sweep's pick: advice only until the user approves it.
        let context = state["agents"][agent]["tune"]["context_best"][model]
            .as_object()
            .map(|b| {
                json!({"setting": b.get("setting"), "pass_rate": b.get("pass_rate"),
                       "usd_per_pass": b.get("usd_per_pass"), "ci95": b.get("ci95"),
                       "at": b.get("at"), "applied": false})
            });
        let mut answer = Answer {
            tier,
            template,
            level: dispatch_level(&state, agent, model),
            why,
            class: None,
            applied: false,
            refused: None,
            probation: ab::probation(&state, agent, model).map(|p| p.1),
            context,
        };
        if let Some(task) = &self.task
            && let Some((_, row)) = find_row(root, task)?
        {
            self.compile(task, &row, &state["agents"][agent], &mut answer)?;
        }
        let e = &mut state["agents"][agent];
        if e.is_object() {
            e["dispatched_tier"] = json!(answer.applied.then(|| tier.name()));
            ab::save_state(root, &state)?;
        }
        Ok(answer)
    }

    /// Write the prompt to `--prompt-out`; only then is the pick applied.
    fn compile(&self, task: &str, row: &Value, a: &Value, pick: &mut Answer) -> io::Result<()> {
        let tags = row_tags(row).map_err(bad)?;
        pick.class = Some(ab::class_text(&tags));
        let setting = sweep::default_for(&a["tune"], &self.model, row).filter(|_| {
            ab::override_template(a, &self.model).is_none() && tags.scope <= pick.tier.max_scope()
        });
        if let Some(s) = setting {
            pick.template = s.id();
            pick.why = "prompt_sweep";
        }
        let Some(out) = &self.prompt_out else {
            return Ok(());
        };
        let (repo, brief) = (self.repo.as_deref(), brief(row));
        let compiled = if let Some(s) = setting {
            crate::agents::context_window(&self.root, &self.agent, &self.model)
                .and_then(|window| sweep::dispatch(s, row, brief, repo, window))
                .map_err(|e| json!({"reason":e.to_string()}))
        } else {
            compile::compile(&compile::Request {
                task,
                row,
                brief,
                tags: &tags,
                tier: pick.tier,
                level: Some(pick.level),
                repo,
                template: Some(&pick.template),
            })
        };
        match compiled {
            Ok(doc) => {
                fs::write(out, doc["prompt"].as_str().unwrap_or(""))?;
                pick.applied = true;
            }
            Err(doc) => pick.refused = Some(doc),
        }
        Ok(())
    }

    fn print(&self, a: &Answer, env: bool) -> io::Result<String> {
        if let Some(c) = &a.context {
            eprintln!(
                "context advice (not applied): {} (pass rate {}, $/pass {})",
                c["setting"].as_str().unwrap_or("?"),
                c["pass_rate"],
                c["usd_per_pass"]
            );
        }
        let used = |x: String| {
            if a.applied { x } else { "advisory".to_owned() }
        };
        let (tier, template, level) = (
            used(a.tier.name().to_owned()),
            used(a.template.clone()),
            used(a.level.to_string()),
        );
        let file = self.prompt_out.as_ref().filter(|_| a.applied);
        if !env {
            return Ok(crate::canonical::to_string_pretty(&json!({
                "agent": self.agent,
                "model": self.model,
                "prompt_class": a.class,
                "tier": tier,
                "template_version": template,
                "level": level,
                "applied": a.applied,
                "prompt_file": file.map(|p| p.display().to_string()),
                "selected": {"tier": a.tier.name(), "template_version": a.template, "level": a.level},
                "refused": a.refused,
                "why": a.why,
                "probation": a.probation,
                "context_advice": a.context,
            }))?);
        }
        let mut out = format!(
            "DISPATCH_PROMPT_CLASS={}\nDISPATCH_TIER={tier}\nDISPATCH_TEMPLATE_VERSION={template}\nDISPATCH_PROMPT_LEVEL={level}\nDISPATCH_PROMPT_APPLIED={}",
            a.class.as_deref().unwrap_or_default(),
            u8::from(a.applied)
        );
        if let Some(p) = file {
            out.push_str(&format!("\nDISPATCH_PROMPT_FILE={}", p.display()));
        }
        if let Some(c) = &a.context {
            out.push_str(&format!(
                "\nDISPATCH_CONTEXT_ADVICE={}\nDISPATCH_CONTEXT_APPLIED=0",
                c["setting"].as_str().unwrap_or("")
            ));
        }
        if let Some(l) = &a.probation {
            out.push('\n');
            out.push_str(&ab::probation_env(l));
        }
        Ok(out)
    }
}

/// `prompt ab|set|select ...`.
fn execute_ab(sub: &str, args: Vec<String>) -> io::Result<(String, i32)> {
    let mut it = args.into_iter();
    let (mut root, mut agent, mut model, mut task) =
        (crate::store::default_root(), None, None, None);
    let (mut prompt_out, mut repo, mut run_id) = (None::<PathBuf>, None::<PathBuf>, None::<String>);
    let (mut template, mut level, mut clear, mut json_flag, mut env) =
        (None, None, false, false, false);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--root" => root = it.next().ok_or_else(wrong_line)?.into(),
            "--agent" => agent = Some(it.next().ok_or_else(wrong_line)?),
            "--model" => model = Some(it.next().ok_or_else(wrong_line)?),
            "--task" => task = Some(it.next().ok_or_else(wrong_line)?),
            "--run-id" => run_id = Some(it.next().ok_or_else(wrong_line)?),
            "--prompt-out" => prompt_out = Some(it.next().ok_or_else(wrong_line)?.into()),
            "--repo" => repo = Some(it.next().ok_or_else(wrong_line)?.into()),
            "--template" => template = Some(it.next().ok_or_else(wrong_line)?),
            "--level" => {
                let v = it
                    .next()
                    .and_then(|v| v.parse::<u8>().ok())
                    .filter(|v| *v <= 10);
                level = Some(v.ok_or_else(|| wrong_words("--level must be 0-10"))?);
            }
            "--clear" => clear = true,
            "--json" => json_flag = true,
            "--env" => env = true,
            _ => return Err(wrong_line()),
        }
    }
    let now = crate::clock::seconds(crate::clock::now());
    match sub {
        "ab" if json_flag => {
            let _state_lock = ab::lock_state(&root)?;
            let mut state = ab::load_state(&root)?;
            let (doc, changed) = ab::report(&root, &mut state, agent.as_deref(), &now)?;
            if changed {
                ab::save_state(&root, &state)?;
            }
            Ok((crate::canonical::to_string_pretty(&doc)?, 0))
        }
        "set" => {
            let agent = agent.ok_or_else(wrong_line)?;
            let doc = ab::set_for(
                &root,
                &agent,
                model.as_deref(),
                template.as_deref(),
                level,
                clear,
                &now,
            )?;
            Ok((crate::canonical::to_string_pretty(&doc)?, 0))
        }
        "select" if json_flag || env => {
            let (Some(agent), Some(model)) = (agent, model) else {
                return Err(wrong_line());
            };
            let select = Select {
                root,
                agent: agent_name(&agent),
                model,
                task,
                run_id,
                prompt_out,
                repo,
            };
            let answer = select.answer(&now)?;
            Ok((select.print(&answer, env)?, 0))
        }
        _ => Err(wrong_line()),
    }
}

/// `aeon tune --agent X [--model M] [--setpoint V] [--dry-run | --mode benchmark --approved TOKEN] [--max-usd D] [--root DIR] [--json]`
/// or `aeon tune --all --due [...]` . Without `--approved` it is a
/// dry run: the plan (agents, attempts, estimated tokens and dollars, quota
/// used) and the approval token only that plan produces. A real pass that
/// calibrates needs `--approved TOKEN`.
pub fn execute_tune_cmd(args: Vec<OsString>) -> io::Result<String> {
    if args.first().is_some_and(|a| a == "show") {
        return execute_tuning_read(args.into_iter().skip(1));
    }
    let mut it = args.into_iter().map(|a| a.to_string_lossy().into_owned());
    let (mut root, mut agent, mut model) = (crate::store::default_root(), None, None);
    let (mut all, mut due, mut dry, mut setpoint) = (false, false, false, pid::DEFAULT_SETPOINT);
    let (mut approved, mut max_usd) = (None::<String>, tune::DEFAULT_MAX_USD);
    let (mut sweep, mut ignore_off, mut pace) = (false, false, None::<f64>);
    let mut context_sweep = false;
    let mut prompt_sweep = false;
    let mut role = None;
    let mut benchmark = false;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--root" => root = it.next().ok_or_else(wrong_line)?.into(),
            "--agent" => agent = Some(it.next().ok_or_else(wrong_line)?),
            "--model" => model = Some(it.next().ok_or_else(wrong_line)?),
            "--mode" if it.next().as_deref() == Some("benchmark") => benchmark = true,
            "--approved" => approved = Some(it.next().ok_or_else(wrong_line)?),
            "--max-usd" => {
                max_usd = it
                    .next()
                    .and_then(|v| v.parse::<f64>().ok())
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .ok_or_else(|| bad("--max-usd must be a number of dollars, 0 or more"))?
            }
            "--setpoint" => {
                setpoint = it
                    .next()
                    .and_then(|v| v.parse::<f64>().ok())
                    .filter(|v| *v > 0.0 && *v <= 1.0)
                    .ok_or_else(|| wrong_words("--setpoint must be within (0, 1]"))?
            }
            "--all" => all = true,
            "--due" => due = true,
            "--dry-run" => dry = true,
            "--effort-sweep" => sweep = true,
            "--context-sweep" => context_sweep = true,
            "--prompt-sweep" => prompt_sweep = true,
            "--role" => role = Some(it.next().ok_or_else(wrong_line)?),
            "--ignore-off" => ignore_off = true,
            "--pace" => {
                pace = Some(
                    it.next()
                        .and_then(|v| v.parse::<f64>().ok())
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .ok_or_else(|| {
                            wrong_words("--pace must be attempts per minute, above 0")
                        })?,
                )
            }
            "--json" => {}
            _ => return Err(wrong_line()),
        }
    }
    if agent.is_some() == all
        || all != due
        || (all && model.is_some())
        || (dry && approved.is_some())
        || (ignore_off && all)
        || (context_sweep && (all || sweep))
        || (prompt_sweep && (all || sweep || context_sweep))
        || role
            .as_deref()
            .is_some_and(|r| !prompt_sweep || !sweep::ROLES.contains(&r))
    {
        return Err(wrong_line());
    }
    // A real pass calibrates (runs benchmarks): benchmark mode only.
    if approved.is_some() && !benchmark {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "tune calibrates only in benchmark mode: pass --mode benchmark",
        ));
    }
    // Dry by default: only an approval token makes a real pass.
    let dry = dry || approved.is_none();
    let opts = tune::Opts {
        agent: agent.as_deref(),
        model: model.as_deref(),
        all_due: all,
        dry_run: dry,
        setpoint,
        approved: approved.as_deref(),
        max_usd,
        effort_sweep: sweep,
        context_sweep,
        prompt_sweep: prompt_sweep.then_some(role.as_deref().unwrap_or("all")),
        ignore_off,
        pace,
        now: crate::clock::now(),
    };
    let mut runner = tune::BenchRunner {
        root: root.clone(),
        pace,
        budget: None,
    };
    Ok(crate::canonical::to_string_pretty(&tune::run(
        &root,
        &mut runner,
        &opts,
    )?)?)
}

/// The stored tuning fields one agent's tuning-state entry may carry.
pub const TUNING_FIELDS: &[&str] = &[
    "model",
    "effort",
    "temperature",
    "top_p",
    "top_k",
    "seed",
    "tier",
    "template",
    "level",
    "gains",
    "pid",
    "tune",
    "winners",
];

/// Tuning parameters served on request (`aeon tune show`, the `tuning`
/// MCP tool): the stored [`TUNING_FIELDS`] per agent from ROOT's
/// tuning-state.json, agents by name, optionally one agent (any case).
/// Read only: nothing is applied or written, not even for a broken file.
pub fn tuning(root: &Path, agent: Option<&str>) -> io::Result<Value> {
    let mut state: Value = match ab::read_state_text(root) {
        Ok(t) => serde_json::from_str(&t).map_err(|e| {
            io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", ab::STATE))
        })?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(e),
    };
    tune::evidence::strike(&mut state, &*crate::strike::Strikes::load(root)?);
    let mut agents = serde_json::Map::new();
    if let Some(all) = state["agents"].as_object() {
        let mut names: Vec<&String> = all.keys().collect();
        names.sort();
        for name in names {
            if agent.is_some_and(|a| !a.eq_ignore_ascii_case(name)) {
                continue;
            }
            let entry: serde_json::Map<String, Value> = TUNING_FIELDS
                .iter()
                .filter_map(|f| Some((f.to_string(), all[name].get(*f)?.clone())))
                .collect();
            agents.insert(name.clone(), Value::Object(entry));
        }
    }
    Ok(json!({"agents": agents}))
}

/// `tune show [--agent X] [--root DIR] [--json]`.
fn execute_tuning_read(args: impl Iterator<Item = OsString>) -> io::Result<String> {
    let mut it = args.map(|a| a.to_string_lossy().into_owned());
    let (mut root, mut agent) = (crate::store::default_root(), None);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--root" => root = it.next().ok_or_else(wrong_line)?.into(),
            "--agent" if agent.is_none() => agent = Some(it.next().ok_or_else(wrong_line)?),
            "--json" => {}
            _ => return Err(wrong_line()),
        }
    }
    Ok(crate::canonical::to_string_pretty(&tuning(
        &root,
        agent.as_deref(),
    )?)?)
}

/// `prompt tune-step [--agent X] [--metric landed|lpd] [--setpoint V] [--dry-run] [--root DIR] --json`.
fn execute_tune(args: Vec<String>) -> io::Result<String> {
    let mut it = args.into_iter();
    let (mut root, mut agent, mut metric, mut setpoint) = (
        crate::store::default_root(),
        None,
        pid::Metric::Landed,
        None,
    );
    let (mut dry, mut js) = (false, false);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--root" => root = it.next().ok_or_else(wrong_line)?.into(),
            "--agent" => agent = Some(it.next().ok_or_else(wrong_line)?),
            "--metric" => {
                metric = match it.next().as_deref() {
                    Some("landed") => pid::Metric::Landed,
                    Some("lpd") => pid::Metric::LinesPerDime,
                    _ => return Err(wrong_words("--metric must be landed or lpd")),
                }
            }
            "--setpoint" => {
                let v = it
                    .next()
                    .and_then(|v| v.parse::<f64>().ok())
                    .filter(|v| v.is_finite() && *v > 0.0);
                setpoint =
                    Some(v.ok_or_else(|| wrong_words("--setpoint must be a positive number"))?);
            }
            "--dry-run" => dry = true,
            "--json" => js = true,
            _ => return Err(wrong_line()),
        }
    }
    if !js {
        return Err(wrong_line());
    }
    let setpoint = match (setpoint, metric) {
        (Some(v), _) => v,
        (None, pid::Metric::Landed) => pid::DEFAULT_SETPOINT,
        (None, pid::Metric::LinesPerDime) => {
            return Err(wrong_words("--metric lpd needs --setpoint"));
        }
    };
    let now = crate::clock::seconds(crate::clock::now());
    let doc = pid::tune_step(
        &root,
        &pid::Tune {
            agent: agent.as_deref(),
            metric,
            setpoint,
            dry_run: dry,
            now: &now,
        },
    )?;
    Ok(crate::canonical::to_string_pretty(&doc)?)
}

#[cfg(test)]
mod tuning_tests {
    use super::*;

    fn temp(name: &str) -> crate::scratch::Scratch {
        crate::scratch::test_dir(&format!("tuning-{name}"))
    }

    #[test]
    fn tune_show_serves_stored_parameters_without_writing() {
        let root = temp("show");
        let state = json!({"agents": {
            "Zed": {"tier": "T1", "unrelated": 1},
            "Grok": {"model": "m", "effort": "high", "temperature": 0.2, "top_p": 0.9,
                     "top_k": 40, "seed": 7, "tier": "T2", "template": "T2-v1",
                     "level": 6, "gains": {"kp": 1.0}, "tune": {"status": "graduated"},
                     "routing_score": 0.97}
        }});
        let text = serde_json::to_string(&state).unwrap();
        fs::write(root.join(ab::STATE), &text).unwrap();
        let all = tuning(&root, None).unwrap();
        let names: Vec<&String> = all["agents"].as_object().unwrap().keys().collect();
        assert_eq!(names, ["Grok", "Zed"]);
        assert_eq!(
            all["agents"]["Grok"],
            json!({"model": "m", "effort": "high", "temperature": 0.2, "top_p": 0.9,
                   "top_k": 40, "seed": 7, "tier": "T2", "template": "T2-v1", "level": 6,
                   "gains": {"kp": 1.0}, "tune": {"status": "graduated"}})
        );
        assert_eq!(all["agents"]["Zed"], json!({"tier": "T1"}));
        let one = execute_tune_cmd(vec![
            "show".into(),
            "--agent".into(),
            "grok".into(),
            "--root".into(),
            root.clone().into_os_string(),
        ])
        .unwrap();
        let one: Value = serde_json::from_str(&one).unwrap();
        assert_eq!(one["agents"].as_object().unwrap().len(), 1);
        assert_eq!(one["agents"]["Grok"]["seed"], 7);
        // Served, never applied: the state file is unchanged.
        assert_eq!(fs::read_to_string(root.join(ab::STATE)).unwrap(), text);
    }

    #[test]
    fn a_real_tune_pass_needs_benchmark_mode() {
        let root = temp("mode");
        let err = execute_tune_cmd(vec![
            "--agent".into(),
            "Grok".into(),
            "--approved".into(),
            "tok".into(),
            "--root".into(),
            root.clone().into_os_string(),
        ])
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("--mode benchmark"));
        // Nothing was written by the refused pass.
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    }
}

#[cfg(test)]
mod mod_edge_tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn profile_tiers_choose_highest_count_case_insensitively() {
        let profile = json!({"profiles": [
            {"agent": "Alpha", "n": 2, "tier": "T1", "model": "first"},
            {"agent": "ALPHA", "n": 9, "tier": "T2", "model": "second"},
            {"agent": "Beta", "n": 1, "tier": "T3", "model": "third"}
        ]});
        let tiers = agent_tiers(&profile);
        assert_eq!(tiers["alpha"].0, Tier::T2);
        assert_eq!(tiers["alpha"].1, "second");
        assert_eq!(tiers["beta"].0, Tier::T3);
        assert!(agent_tiers(&json!({"profiles": null})).is_empty());
    }

    #[test]
    fn stored_tags_are_validated_and_missing_tags_inferred() {
        let inferred = row_tags(&json!({"files": ["one.rs"]})).unwrap();
        assert!(inferred.inferred);
        let stored = json!({"tags": {"kind": "fix", "scope": "file", "context": "read", "checkable": "review"}});
        assert!(!row_tags(&stored).unwrap().inferred);
        assert!(row_tags(&json!({"tags": {"kind": "nonsense"}})).is_err());
    }

    #[test]
    fn entry_points_reject_missing_and_invalid_arguments() {
        for input in [
            &[][..],
            &["tag"][..],
            &["list"][..],
            &["list", "--root"][..],
            &["bogus"][..],
        ] {
            assert_eq!(
                execute(args(input)).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        for input in [
            &[][..],
            &["compile"][..],
            &["compile", "T", "--tier", "T4"][..],
            &["compile", "T", "--level", "11"][..],
            &["compile", "T", "--level", "-1"][..],
            &["ab"][..],
            &["set"][..],
            &["select", "--json"][..],
            &["tune-step", "--json", "--metric", "lpd"][..],
        ] {
            assert_eq!(
                execute_prompt(args(input)).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        for input in [
            &[][..],
            &["--agent", "a", "--max-usd", "NaN"][..],
            &["--agent", "a", "--setpoint", "0"][..],
            &["--all"][..],
            &["--agent", "a", "--pace", "0"][..],
        ] {
            assert_eq!(
                execute_tune_cmd(args(input)).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
    }

    #[test]
    fn dispatch_defaults_and_pid_levels() {
        assert_eq!(
            dispatch_level(&json!({}), "missing", "model"),
            pid::Pid::default().level
        );
        let state = json!({"agents": {"A": {"pid": {"m": {"level": 3}, "n": {"level": 8}}}}});
        assert_eq!(dispatch_level(&state, "A", "m"), 3);
        assert_eq!(dispatch_level(&state, "A", "n"), 8);
    }

    #[test]
    fn queue_lookup_list_and_tag_handle_missing_and_malformed_rows() {
        let root = crate::scratch::test_dir("mod-edge");
        fs::create_dir_all(crate::store::tasks(&root)).unwrap();
        let path = crate::store::tasks(&root).join("Alpha.json");
        fs::write(
            &path,
            r#"[{"task":"T1","files":["one.rs"]},{"task":"T2","tags":{"kind":"bad"}}]"#,
        )
        .unwrap();
        assert_eq!(find_row(&root, "T1").unwrap().unwrap().0, "Alpha");
        assert!(find_row(&root, "missing").unwrap().is_none());
        assert!(tag(&root, "T1", &[]).is_err());
        assert!(tag(&root, "missing", &[("kind".into(), "fix".into())]).is_err());
        let rows = list(&root, Some("Alpha"), &json!({})).unwrap();
        assert_eq!(rows["rows"].as_array().unwrap().len(), 2);
        assert!(rows["rows"][1]["tags_error"].is_string());
        assert!(
            list(&root, Some("Other"), &json!({})).unwrap()["rows"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        fs::write(&path, "not json").unwrap();
        assert_eq!(
            find_row(&root, "T1").unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        fs::remove_dir_all(root).unwrap();
    }
}
