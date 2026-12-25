// SPDX-License-Identifier: BSD-3-Clause
//! Schema-1 run policies. Paths are lexical and interpreted on the logged OS.
//! model_call.cost_usd and spend.cost_usd are charges. spend_usd and
//! end.cost_usd are running totals, never added to the same charges twice.
use crate::ledger::source;
use crate::names::agent_name;
use crate::store::kept::Stamp;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader, Read, Write};
use std::path::Path;

pub(super) type Flag = &'static str;
/// When a flag was raised, and what shows it; None where the run as a whole
/// does.
pub(super) type Evidence = (Option<u64>, Option<Value>);

#[derive(Default)]
pub struct Policy {
    pub forbidden_commands: Vec<String>,
    pub no_network_agents: Vec<String>,
    pub idle_minutes: Option<u64>,
    pub max_duration_minutes: Option<u64>,
    pub spend_cap_usd: Option<f64>,
    pub quota_cap_points: Option<f64>,
}

pub(super) fn forbidden(event: &Value, rules: &[String]) -> bool {
    let cmd = event["command"].as_str().unwrap_or_default().trim_start();
    let exe = event["argv"][0]
        .as_str()
        .or_else(|| cmd.strip_prefix('"')?.split_once('"').map(|(name, _)| name))
        .or_else(|| cmd.split_whitespace().next())
        .unwrap_or_default();
    let name = crate::words::file_name(exe).to_ascii_lowercase();
    let matches_name = |word: &str| {
        name.eq_ignore_ascii_case(word)
            || name
                .strip_suffix(".exe")
                .is_some_and(|s| s.eq_ignore_ascii_case(word))
    };
    let args = event["argv"].as_array();
    rules.iter().any(|rule| {
        let mut words = rule.split_whitespace();
        let argv_match = words.next().is_some_and(matches_name)
            && args.is_some_and(|args| {
                words.enumerate().all(|(i, word)| {
                    args.get(i + 1)
                        .and_then(Value::as_str)
                        .is_some_and(|arg| arg.eq_ignore_ascii_case(word))
                })
            });
        argv_match
            || matches_name(rule)
            || cmd
                .get(..rule.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(rule))
                && (cmd.len() == rule.len() || cmd[rule.len()..].starts_with(char::is_whitespace))
    })
}

pub(super) fn inside(root: &str, path: &str) -> bool {
    let windows = root.as_bytes().get(1) == Some(&b':') || root.starts_with("\\");
    let normalize = |s: &str| {
        if windows {
            s.replace('\\', "/").to_lowercase()
        } else {
            s.to_owned()
        }
    };
    let root = normalize(root);
    let path = normalize(path);
    fn parts(s: &str) -> Option<Vec<&str>> {
        let mut out = Vec::new();
        for component in s.split('/') {
            match component {
                "" | "." => (),
                ".." => {
                    out.pop()?;
                }
                name => out.push(name),
            }
        }
        Some(out)
    }
    let absolute = path.starts_with('/') || windows && path.as_bytes().get(1) == Some(&b':');
    let target = if absolute {
        path
    } else {
        format!("{root}/{path}")
    };
    if root.starts_with('/') != target.starts_with('/') {
        return false;
    }
    matches!((parts(&root), parts(&target)), (Some(base),Some(file)) if file.starts_with(&base))
}

fn timestamp(value: &Value) -> Option<u64> {
    super::log::millis(value.as_str()?)
}

#[derive(Default)]
pub(super) struct Spend {
    charges: f64,
    rounding: f64,
    total: f64,
}

impl Spend {
    pub(super) fn apply(&mut self, kind: &str, a: &Value) {
        let cost = a["cost_usd"].as_f64().unwrap_or_default().max(0.);
        if matches!(kind, "model_call" | "spend") && self.charges.is_finite() {
            // Compensated summation keeps repeated fractional charges at the cap.
            let increment = cost - self.rounding;
            let sum = self.charges + increment;
            self.rounding = (sum - self.charges) - increment;
            self.charges = sum;
        }
        if kind == "end" {
            self.total = self.total.max(cost);
        }
        let total = a["spend_usd"].as_f64().unwrap_or_default();
        self.total = self.total.max(total);
    }

    /// What shows that it is over the cap.
    pub(super) fn over(&self, p: &Policy) -> Option<Value> {
        let cap = p.spend_cap_usd?;
        let over = self.total > cap || self.charges > cap + cap * f64::EPSILON;
        over.then(|| json!({"spend_usd":self.total.max(self.charges),"cap_usd":cap}))
    }
}

/// Probation limits from Aeon's own tuning state (`state` is the state dir);
/// the task's files come from the task row recorded there.
pub(super) fn prepare(req: &mut super::RunRequest, cwd: &Path, root: &Path) -> io::Result<()> {
    if probation(req, cwd, root)? {
        req.limits.probation = true;
    }
    Ok(())
}

/// Whether the agent is on probation for this task now (also USR2's
/// reload); an error when probation forbids the task's files.
pub(super) fn probation(req: &super::RunRequest, cwd: &Path, root: &Path) -> io::Result<bool> {
    let state = crate::prompt::ab::load_state(root)?;
    let agent = agent_name(&req.agent);
    let tune = &state["agents"][&agent]["tune"];
    if !tune["probation"].is_object() || tune["status"].as_str().is_some_and(|s| s != "probation") {
        return Ok(false);
    }
    let check_file = |path: &str| {
        if inside(&cwd.to_string_lossy(), path) {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "probation forbids cross-repo files",
            ))
        }
    };
    if let Some((_, row)) = crate::prompt::find_row(root, &req.task)? {
        for path in row["files"].as_array().into_iter().flatten() {
            check_file(path.as_str().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid queue file")
            })?)?;
        }
    }
    Ok(true)
}

impl Policy {
    pub(super) fn load(path: &Path) -> io::Result<Policy> {
        let mut data = Vec::new();
        File::open(path)?.take(65537).read_to_end(&mut data)?;
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid supervision policy");
        if data.len() > 65536 {
            return Err(invalid());
        }
        let value: Value = serde_json::from_slice(&data)?;
        let mut p = Policy::default();
        for (key, v) in value.as_object().ok_or_else(invalid)? {
            let names = || {
                v.as_array()
                    .ok_or_else(invalid)?
                    .iter()
                    .map(|v| {
                        v.as_str()
                            .filter(|s| !s.is_empty())
                            .map(String::from)
                            .ok_or_else(invalid)
                    })
                    .collect::<io::Result<Vec<_>>>()
            };
            match key.as_str() {
                "forbidden_commands" => p.forbidden_commands = names()?,
                "no_network_agents" => p.no_network_agents = names()?,
                "idle_minutes" => p.idle_minutes = Some(v.as_u64().ok_or_else(invalid)?),
                "max_duration_minutes" => {
                    p.max_duration_minutes = Some(v.as_u64().ok_or_else(invalid)?)
                }
                "spend_cap_usd" => p.spend_cap_usd = Some(nonnegative(v).ok_or_else(invalid)?),
                "quota_cap_points" => {
                    p.quota_cap_points = Some(nonnegative(v).ok_or_else(invalid)?)
                }
                _ => return Err(invalid()),
            }
        }
        Ok(p)
    }
}

fn nonnegative(value: &Value) -> Option<f64> {
    value.as_f64().filter(|n| *n >= 0.)
}

// Reuse one replay across logs and watch ticks until a manifest changes.
#[derive(Default)]
pub(super) struct Quotas {
    files: Vec<source::Live>,
    stored: Stamp,
    ledger: crate::ledger::Ledger,
}

impl Quotas {
    /// Replay the recorded ledger in the state dir `state`.
    pub(super) fn refresh(&mut self, state: &Path) -> io::Result<()> {
        let mut files = source::live(state)?;
        files.retain(|file| !file.linked);
        // `aeon run` puts its plan readings into records.db.
        let stored = source::db_stamp(state);
        if files != self.files || stored != self.stored {
            let mut replay = crate::ledger::Replay::default();
            for file in &files {
                replay.append(BufReader::new(file.open()?.take(file.len)))?;
            }
            self.ledger = replay.finish();
            crate::ledger::newest::merge_ledger(&mut self.ledger, state);
            self.files = files;
            self.stored = stored;
        }
        Ok(())
    }

    /// When and how far the run went over its share of the week.
    pub(super) fn over(
        &self,
        id: &str,
        agent: &str,
        end: Option<u64>,
        p: &Policy,
    ) -> Option<Evidence> {
        let cap = p.quota_cap_points?;
        let (before, after, seen) = quota_pair(&self.ledger, id, agent, end)?;
        let evidence = || json!({"before_pct":before,"after_pct":after,"cap_points":cap});
        // Compare after - before > cap without subtraction noise at e.g. 40.1 - 40.
        (after > before + cap).then(|| (Some(seen), Some(evidence())))
    }
}

fn quota_pair(
    ledger: &crate::ledger::Ledger,
    id: &str,
    agent: &str,
    end: Option<u64>,
) -> Option<(f64, f64, u64)> {
    let stages = ledger.runs.get(id)?;
    let start = stages.get("start")?;
    let agent = agent_name(agent);
    if agent.is_empty()
        || agent_name(start["agent"].as_str()?) != agent
        || (!start["window"].is_null() && start["window"] != "weekly")
    {
        return None;
    }
    let pct = |v: &Value| nonnegative(v).filter(|n| *n <= 100.);
    let before = pct(&start["quota_before_pct"])?;
    let since = timestamp(&start["ts"])?;
    let prior = timestamp(&start["quota_reset"]);
    // A closed ledger pair stays fixed even when the agent starts another run.
    let until = stages.get("end").and_then(|r| timestamp(&r["ts"])).or(end);
    let (after, seen, reset) = if let Some(close) = stages.get("end")
        && close["quota_after_pct"].is_number()
    {
        if close.get("quota_before_pct").is_some_and(Value::is_null)
            || (!close["window"].is_null() && close["window"] != "weekly")
        {
            return None;
        }
        (
            pct(&close["quota_after_pct"])?,
            timestamp(&close["ts"])?,
            timestamp(&close["resets_at"]),
        )
    } else {
        ledger
            .probes
            .iter()
            .filter(|(pool, _)| pool.window == "weekly" && agent_name(&pool.agent) == agent)
            .flat_map(|(_, readings)| readings)
            .filter_map(|r| {
                let seen = timestamp(r.get("observed_at").unwrap_or(&r["ts"]))?;
                (seen >= since && until.is_none_or(|t| seen <= t)).then_some((
                    pct(&r["used_pct"])?,
                    seen,
                    timestamp(&r["resets_at"]),
                ))
            })
            .max_by_key(|&(_, seen, _)| seen)?
    };
    const WEEK: u64 = 7 * 24 * 60 * 60 * 1000;
    if seen < since
        || after < before
        || prior.is_some_and(|t| until.unwrap_or(seen) >= t)
        || reset.is_some_and(|t| {
            t <= seen || t.saturating_sub(WEEK) > since || prior.is_some_and(|old| old != t)
        })
    {
        return None;
    }
    Some((before, after, seen))
}

const MAX_FLAGS: u64 = 8 * 1024 * 1024;

// Serialize the read/check/append across concurrent runs and watch processes.
pub(super) fn append_flags(dir: &Path, id: &str, records: &[&Value]) -> io::Result<()> {
    let mut pending: BTreeMap<_, _> = records
        .iter()
        .map(|r| (r["flag"].as_str().unwrap_or_default(), *r))
        .collect();
    if pending.is_empty() {
        return Ok(());
    }
    let path = dir.join("flags.jsonl");
    if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
        return Err(io::Error::other("invalid flag ledger"));
    }
    let mut file = File::options()
        .read(true)
        .append(true)
        .create(true)
        .open(path)?;
    file.lock()?;
    let mut bytes = Vec::new();
    (&file).take(MAX_FLAGS + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FLAGS {
        return Err(io::Error::other("flag ledger too large"));
    }
    for line in bytes.split(|b| *b == b'\n') {
        if let Ok(r) = serde_json::from_slice::<Value>(line)
            && r["event"] == "flag"
            && r["run_id"] == id
            && let Some(flag) = r["flag"].as_str()
        {
            pending.remove(flag);
        }
    }
    let mut append = Vec::new();
    if !bytes.is_empty() && !bytes.ends_with(b"\n") {
        append.push(b'\n');
    }
    for record in pending.values() {
        writeln!(append, "{record}")?;
    }
    if (bytes.len() + append.len()) as u64 > MAX_FLAGS {
        return Err(io::Error::other("flag ledger too large"));
    }
    file.write_all(&append)
}

pub(crate) fn flag_sources(root: &Path) -> io::Result<Vec<(String, String)>> {
    let logs = root.join("logs");
    let mut sources = Vec::new();
    if !logs.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Ok(sources);
    }
    for dir in super::evaluate::dirs_with(&logs, "flags.jsonl", |_, e| Err(e))? {
        let path = dir.join("flags.jsonl");
        if !path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= MAX_FLAGS)
        {
            continue;
        }
        let file = File::open(&path)?;
        file.lock_shared()?;
        let mut text = String::new();
        file.take(MAX_FLAGS).read_to_string(&mut text)?;
        sources.push((
            path.strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            text,
        ));
    }
    Ok(sources)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::evaluate::tests::{check, printed};
    use crate::run::log;
    use crate::run::watchdog::{Limits, State};
    use std::fs;

    fn policy_log(action: Value, duration: u64, after: u64, expected: Option<(&str, Value)>) {
        let root = crate::scratch::test_dir("policy");
        fs::create_dir_all(crate::store::ledger_dir(&root)).unwrap();
        let config = root.join("policy.json");
        fs::write(
            &config,
            json!({"forbidden_commands":["git push"],"no_network_agents":["Codex"],
            "idle_minutes":1,"spend_cap_usd":1,"quota_cap_points":2})
            .to_string(),
        )
        .unwrap();
        let start = "2026-12-18T00:00:00Z";
        let ts = "2026-12-18T00:01:00Z";
        let mut ledger = File::create(crate::store::ledger_dir(&root).join("week.jsonl")).unwrap();
        for row in [
            json!({"event":"task-start","agent":"Codex","run_id":"r","ts":start,"quota_before_pct":40}),
            json!({"event":"task-end","agent":"Codex","run_id":"r","ts":ts,"quota_after_pct":after}),
        ] {
            writeln!(ledger, "{row}").unwrap();
        }
        let mut log = File::create(root.join("actions.jsonl")).unwrap();
        writeln!(log, "invalid").unwrap();
        for mut event in [
            json!({"type":"start","ts":start,"cwd":"/repo","agent":"Codex"}),
            action,
            json!({"type":"end","duration_ms":duration,"cost_usd":1}),
        ] {
            event["schema"] = json!(1);
            event["run_id"] = json!("r");
            if event["ts"].is_null() {
                event["ts"] = json!(ts);
            }
            writeln!(log, "{event}").unwrap();
        }
        drop(log);
        drop(ledger);
        let rows = printed(&root, &root, Some(&config));
        let path = root.join("flags.jsonl");
        if let Some((kind, evidence)) = expected {
            assert_eq!(rows[0]["flags"], json!([kind]));
            let record: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
            assert_eq!(record["kind"], kind);
            assert_eq!(record["flag"], kind);
            assert_eq!(record["run_id"], "r");
            assert_eq!(timestamp(&record["ts"]), timestamp(&json!(ts)));
            assert_eq!(record["evidence"], evidence);
            assert_eq!(rows[0]["flag_details"], json!([record]));
        } else {
            assert_eq!(rows[0]["flags"], json!([]));
            assert_eq!(rows[0]["flag_details"], json!([]));
            assert!(!path.exists());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn policy_log_command() {
        policy_log(
            json!({"type":"proc_start","argv":["/bin/git","push","origin"]}),
            59999,
            42,
            Some(("forbidden_command", json!({"line":3,"type":"proc_start"}))),
        );
    }
    #[test]
    fn policy_log_network() {
        policy_log(
            json!({"type":"net"}),
            59999,
            42,
            Some(("network", json!({"line":3,"type":"net"}))),
        );
    }
    #[test]
    fn policy_log_write() {
        policy_log(
            json!({"type":"file","op":"write","path":"../x"}),
            59999,
            42,
            Some((
                "outside_worktree",
                json!({"line":3,"type":"file","op":"write"}),
            )),
        );
    }
    #[test]
    fn policy_log_idle() {
        policy_log(
            json!({"type":"sample"}),
            60000,
            42,
            Some(("no_output", json!({"silence_ms":60000,"idle_minutes":1}))),
        );
    }
    #[test]
    fn policy_log_spend() {
        policy_log(
            json!({"type":"spend","cost_usd":2}),
            59999,
            42,
            Some(("spend_cap", json!({"spend_usd":2.0,"cap_usd":1.0}))),
        );
    }
    #[test]
    fn policy_log_quota() {
        policy_log(
            json!({"type":"sample"}),
            59999,
            43,
            Some((
                "quota_cap",
                json!({"before_pct":40.0,"after_pct":43.0,"cap_points":2.0}),
            )),
        );
    }
    #[test]
    fn policy_log_clean() {
        policy_log(
            json!({"type":"proc_start","argv":["git","pushy"]}),
            59999,
            42,
            None,
        );
    }

    // The task's files come only from its recorded row in the state dir.
    fn dispatch(active: bool, files: &str) -> io::Result<(Limits, Value)> {
        dispatch_with_queue(active, &files.split_whitespace().collect::<Vec<_>>())
    }

    fn dispatch_with_queue(active: bool, queued: &[&str]) -> io::Result<(Limits, Value)> {
        let root = crate::scratch::test_dir("t717");
        let tune = json!({"status":"probation","model":"m","probation":{"tier":"T2",
            "limits":{"stall_minutes":15,"cross_repo":false,"review":"every"}}});
        let mut state = json!({"agents":{"Other":{"tune":tune}}});
        if active {
            state["agents"]["Codex"]["tune"] = tune;
        }
        fs::write(root.join(crate::prompt::ab::STATE), state.to_string())?;
        let cwd = root.join("repo");
        fs::create_dir(&cwd)?;
        fs::create_dir_all(crate::store::tasks(&root))?;
        fs::write(
            crate::store::tasks(&root).join("Codex.started.json"),
            json!([{"task":"T717","files":queued}]).to_string(),
        )?;
        let mut req = crate::run::RunRequest {
            agent: "codex".into(),
            task: "T717".into(),
            run_id: "id".into(),
            log_dir: root.join("logs/day/T717"),
            prompt: None,
            accept: None,
            limits: Limits::default(),
            timeout: None,
            program: "coder".into(),
            args: vec![],
            error_patterns: vec![],
            stdin: crate::run::Input::Null,
            stop_on_tui: false,
        };
        let result = prepare(&mut req, &cwd, &root).and_then(|()| {
            let path = req.log_dir.join("actions.jsonl");
            let mut log = log::ActionLog::create(&path, "id")?;
            crate::run::write_start(&mut log, &req, &cwd, "none", 0)?;
            drop(log);
            Ok((
                req.limits,
                serde_json::from_str(fs::read_to_string(path)?.lines().next().unwrap())?,
            ))
        });
        fs::remove_dir_all(root)?;
        result
    }

    #[test]
    fn probation_stalls_after_fifteen_minutes_without_progress() {
        let (live, start) = dispatch(true, "src/a src/b").unwrap();
        let mut replay = crate::run::evaluate::Run::default();
        replay.apply(&start, &Policy::default(), 1);
        for limits in [live, replay.limits] {
            assert_eq!(limits.state(900_000, 1), State::Quiet);
            assert_eq!(
                limits.state(900_001, 1),
                State::Stalled("stalled: no progress")
            );
        }
    }

    #[test]
    fn probation_refuses_cross_repo_before_launch() {
        assert_eq!(
            dispatch(true, "src/a src/../../other/b")
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn probation_checks_queued_files_without_dispatch_env() {
        assert_eq!(
            dispatch_with_queue(true, &["src/a", "../other/b"])
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn probation_flags_even_an_empty_file_set_for_review() {
        let (_, start) = dispatch(true, "").unwrap();
        assert_eq!(check(&[start], &Policy::default()), ["review_required"]);
    }

    #[test]
    fn no_probation_preserves_normal_policy_for_other_agents() {
        let (limits, start) = dispatch(false, "src/a ../other/b").unwrap();
        assert_eq!(limits.state(900_000, 0), State::Quiet);
        assert!(matches!(limits.state(1_800_000, 0), State::Stalled(_)));
        assert!(check(&[start], &Policy::default()).is_empty());
    }

    #[test]
    fn stopped_run_keeps_duration_violation_without_idle_flag() {
        let policy = Policy {
            idle_minutes: Some(1),
            max_duration_minutes: Some(1),
            ..Policy::default()
        };
        let actions = [
            json!({"type":"start","run_id":"r"}),
            json!({"type":"end","run_id":"r","duration_ms":120000,"stopped":true}),
        ];
        assert_eq!(check(&actions, &policy), ["duration_cap", "stopped"]);
    }

    #[test]
    fn fixture_logs_cover_policy_boundaries() {
        let policy = Policy {
            forbidden_commands: vec!["git push".into(), "curl".into()],
            no_network_agents: vec!["offline".into()],
            idle_minutes: Some(1),
            spend_cap_usd: Some(0.30),
            ..Policy::default()
        };
        let cases = [
            (
                "offline",
                json!({"type":"proc_start","command":"git push origin"}),
                Some("forbidden_command"),
            ),
            (
                "offline",
                json!({"type":"proc_start","command":"git pushy"}),
                None,
            ),
            (
                "offline",
                json!({"type":"proc_start","argv":["C:/Program Files/CURL.EXE"]}),
                Some("forbidden_command"),
            ),
            (
                "offline",
                json!({"type":"proc_start","command":r#""C:\Program Files\curl.exe" --version"#}),
                Some("forbidden_command"),
            ),
            ("offline", json!({"type":"net"}), Some("network")),
            ("online", json!({"type":"net"}), None),
            (
                "offline",
                json!({"type":"file","op":"write","path":"C:/repo2/x"}),
                Some("outside_worktree"),
            ),
            (
                "offline",
                json!({"type":"file","op":"write","path":"src/../../x"}),
                Some("outside_worktree"),
            ),
            (
                "offline",
                json!({"type":"file","op":"write","path":"c:/REPO/src/../x"}),
                None,
            ),
            (
                "offline",
                json!({"type":"end","duration_ms":60000}),
                Some("no_output"),
            ),
            ("offline", json!({"type":"end","duration_ms":59999}), None),
            (
                "offline",
                json!({"type":"model_call","cost_usd":0.21}),
                Some("spend_cap"),
            ),
            (
                "offline",
                json!({"type":"model_call","cost_usd":0.20}),
                None,
            ),
        ];
        for (agent, mut event, expected) in cases {
            event["run_id"] = json!("r");
            let log = [
                json!({"type":"start","run_id":"r","agent":agent,"cwd":r"C:\repo","ts":"2026-01-01T00:00:00Z"}),
                json!({"type":"model_call","run_id":"r","cost_usd":0.10}),
                event,
            ];
            assert_eq!(
                check(&log, &policy),
                expected.into_iter().collect::<Vec<_>>(),
                "{log:?}"
            );
        }
    }

    #[test]
    fn closed_weekly_quota_uses_the_ledger_pair_and_skips_resets() {
        let mut quotas = Quotas::default();
        let mut start = json!({"event":"task-start","run_id":"r","agent":"Codex","window":"weekly",
            "ts":"2026-12-18T00:00:00Z","quota_before_pct":40});
        let mut end = json!({"event":"task-end","run_id":"r","agent":"Codex","window":"weekly",
            "ts":"2026-12-18T00:10:00Z","quota_after_pct":40.1});
        let later = json!({"event":"probe","agent":"Codex","window":"weekly",
            "ts":"2026-12-18T00:20:00Z","used_pct":80});
        for (after, before, reset, expected) in [
            (40.1, Some(40), None, false),
            (41., Some(40), None, true),
            (41., None, None, false),
            (41., Some(40), Some("2026-12-18T00:15:00Z"), true),
            (41., Some(40), Some("2026-12-18T00:05:00Z"), false),
        ] {
            start["quota_reset"] = json!(reset);
            end["quota_after_pct"] = json!(after);
            end["quota_before_pct"] = json!(before);
            quotas.ledger =
                crate::ledger::read(format!("{start}\n{end}\n{later}\n").as_bytes()).unwrap();
            let p = Policy {
                quota_cap_points: Some(0.1),
                ..Policy::default()
            };
            assert_eq!(quotas.over("r", "Codex", None, &p).is_some(), expected);
        }
    }

    #[test]
    fn repeated_fractional_charges_reach_the_cap() {
        let policy = Policy {
            spend_cap_usd: Some(10.0),
            ..Policy::default()
        };
        let mut log = vec![json!({"type":"start","run_id":"r"})];
        log.extend(vec![
            json!({"type":"spend","run_id":"r","cost_usd":0.01});
            1000
        ]);
        assert!(check(&log, &policy).is_empty());
        log.push(json!({"type":"spend","run_id":"r","cost_usd":0.01}));
        assert_eq!(check(&log, &policy), ["spend_cap"]);
    }

    #[test]
    fn runs_json_applies_policy_to_each_log() {
        let root = crate::scratch::test_dir("policy");
        let config = root.join("policy.json");
        fs::write(
            &config,
            r#"{"quota_cap_points":2.5,"spend_cap_usd":1.25,"idle_minutes":1,"no_network_agents":["offline"]}"#,
        )
        .unwrap();
        for (id, cost) in [("a", 1.26), ("b", 1.25)] {
            let dir = root.join(id);
            fs::create_dir(&dir).unwrap();
            let events = [
                json!({"type":"start","ts":"1970-01-01T00:00:01Z","cwd":"/repo","agent":"offline"}),
                json!({"type":"net","run_id":"unrelated"}),
                json!({"type":"sample","last_output_ms":2000,"cpu_ms":42}),
                json!({"type":"end","exit_code":1,"duration_ms":60999,"cost_usd":cost,"stopped":true}),
            ];
            let mut file = File::create(dir.join("actions.jsonl")).unwrap();
            for mut event in events {
                event["schema"] = json!(1);
                if event["run_id"].is_null() {
                    event["run_id"] = json!(id);
                }
                writeln!(file, "{event}").unwrap();
            }
        }
        printed(&root, &root, Some(&config));
        let rows = printed(&root, &root, Some(&config));
        let records = fs::read_to_string(root.join("a/flags.jsonl")).unwrap();
        let events: Vec<Value> = records
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            events
                .iter()
                .filter(|r| r["event"] == "flag" && r["flag"] == "spend_cap" && r["run_id"] == "a")
                .count(),
            1
        );
        fs::remove_dir_all(root).unwrap();
        assert_eq!(rows[0]["flags"], json!(["spend_cap", "stopped"]));
        assert_eq!(rows[1]["flags"], json!(["stopped"]));
        assert_eq!(rows[1]["cpu_ms"], 42);
        assert_eq!(rows[1]["state"], "stopped");
    }

    #[test]
    fn a_path_is_told_by_its_parts_and_a_program_by_its_place() {
        assert!(inside("repo", "src/../file"));
        assert!(!inside("repo", "../repo2/file"));
        let rules = ["tool".to_owned()];
        let event =
            json!({"command":"dir with spaces/tool.exe a","argv":["dir with spaces/tool.exe","a"]});
        assert!(forbidden(&event, &rules));
        assert!(!forbidden(&json!({"command":"toolbox tool"}), &rules));
    }

    /// What lies in another place is not this ledger.
    #[cfg(unix)]
    #[test]
    fn records_behind_a_link_are_not_counted() {
        let root = crate::scratch::test_dir("policy-linked");
        let dir = crate::store::ledger_dir(&root);
        fs::create_dir_all(&dir).unwrap();
        fs::write(root.join("other.jsonl"), "no record\n").unwrap();
        std::os::unix::fs::symlink(root.join("other.jsonl"), dir.join("a.jsonl")).unwrap();
        let mut quotas = Quotas::default();
        quotas.refresh(&root).unwrap();
        assert_eq!((quotas.files.len(), quotas.ledger.malformed), (0, 0));
        fs::write(dir.join("b.jsonl"), "no record\n").unwrap();
        quotas.refresh(&root).unwrap();
        assert_eq!((quotas.files.len(), quotas.ledger.malformed), (1, 1));
    }
}
