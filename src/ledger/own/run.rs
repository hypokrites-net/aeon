// SPDX-License-Identifier: BSD-3-Clause
//! One run, folded from its events.

use crate::protocol::{a2a, cdevents};
use crate::report::hourly::parse_time;
use chrono::DateTime;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// The status metadata that closes a run without saying how it ended.
pub(crate) const END: &str = "liminal.end";

/// One start of a run. A dispatcher may start the same run ID again.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Attempt {
    /// False when only the end was seen: the key is then no start time.
    pub(super) started: bool,
    pub(super) end: Option<String>,
    pub(super) state: Option<String>,
    pub(super) exit: Option<i64>,
    pub(super) input: Option<i64>,
    pub(super) output: Option<i64>,
    pub(super) cached: Option<i64>,
    pub(super) usd: Option<(f64, String)>,
    /// Its newest state waits for the user's answer.
    pub(super) waiting: bool,
    /// Since when it sleeps (`liminal.hibernated`): its processes were ended
    /// to go on later, and the run is the same when it does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) asleep: Option<String>,
    /// How long it slept in all: no time of its work.
    #[serde(skip_serializing_if = "is_zero")]
    pub(super) slept_ms: i64,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// The status metadata of a run that goes to sleep (true) or goes on (false).
pub(crate) const HIBERNATED: &str = "liminal.hibernated";

/// A run no process carries any more, closed by Aeon: how it ended is not
/// known, so it is neither landed nor failed.
pub(crate) const LOST: &str = "lost";

/// What the events say of a run's newest start.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Begun {
    pub task: Option<String>,
    pub project: Option<String>,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The folder of its logs.
    pub log: Option<String>,
    pub start: String,
    /// None while it is open.
    pub end: Option<String>,
    pub lost: bool,
    pub waiting: bool,
    /// It sleeps: it is open, and nothing carries it on purpose.
    pub asleep: bool,
}

/// A delivery stage: a landing, a rejection, a review or a test run.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Stage {
    /// When it was said. The newest word on a run counts.
    pub(super) ts: String,
    /// When it landed, where that was said later.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reviewer: Option<String>,
    /// landed, rejected or superseded; None for a review, which decides nothing.
    pub(super) result: Option<String>,
    /// What a review reported: reviewed, or a test run's outcome.
    pub(super) review: Option<String>,
    pub(super) reason: Option<String>,
    pub(super) repo: Option<String>,
    pub(super) commit: Option<String>,
    pub(super) added: Option<i64>,
    pub(super) removed: Option<i64>,
    pub(super) test_lines: Option<i64>,
    pub(super) code_lines: Option<i64>,
    pub(super) usd: Option<(f64, String)>,
}

impl Stage {
    /// When it happened.
    pub(super) fn when(&self) -> &str {
        self.at.as_deref().unwrap_or(&self.ts)
    }
}

/// Files and lines of a run, from its `change` artifact or its SMF/1 result.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Lines {
    pub(super) ts: String,
    pub(super) files: Option<i64>,
    pub(super) added: Option<i64>,
    pub(super) removed: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Run {
    pub(super) task: Option<String>,
    /// What it is called: the first name that was said.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) title: Option<String>,
    pub(super) project: Option<String>,
    pub(super) agent: Option<String>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) log: Option<String>,
    /// The host it ran on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) host: Option<String>,
    /// The accounts it ran under ([`crate::tools`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) os_account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) account: Option<String>,
    pub(super) smf: Option<String>,
    pub(super) change: Option<Lines>,
    pub(super) reported: Option<Lines>,
    /// What the newest start left to explain it ([`crate::run::record`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) record: Option<Value>,
    /// By start time.
    pub(super) attempts: BTreeMap<String, Attempt>,
    /// By event ID.
    pub(super) stages: BTreeMap<String, Stage>,
}

/// UTC with milliseconds, so times compare as text.
fn stamp(raw: &str) -> Option<String> {
    let t = DateTime::parse_from_rfc3339(raw).ok()?;
    Some(crate::clock::millis(t.to_utc()))
}

fn text(v: &Value) -> Option<String> {
    v.as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
}

fn cost(v: &Value) -> Option<(f64, String)> {
    let usd = v["liminal.cost.usd"]
        .as_f64()
        .filter(|n| n.is_finite() && *n >= 0.)?;
    let kind = v["liminal.cost.kind"].as_str()?;
    crate::protocol::COST_KINDS
        .contains(&kind)
        .then(|| (usd, kind.to_owned()))
}

/// `N +A -R`, the SMF/1 `files` line; anything else is no figure.
pub(super) fn smf_lines(raw: &str) -> Option<(i64, i64, i64)> {
    let mut words = raw.split_whitespace();
    let files = words.next()?.parse().ok()?;
    let added = words.next()?.strip_prefix('+')?.parse().ok()?;
    let removed = words.next()?.strip_prefix('-')?.parse().ok()?;
    words.next().is_none().then_some((files, added, removed))
}

/// The folder of a `file://` URL.
pub(super) fn folder(url: &str) -> Option<String> {
    let path = url.strip_prefix("file://")?;
    let drive = path.as_bytes().get(2) == Some(&b':');
    let path = if drive { &path[1..] } else { path };
    path.rsplit_once('/').map(|(dir, _)| dir.to_owned())
}

/// The run an event belongs to. An event sent without a run ID is kept under
/// its task: which run it meant is not known.
pub(super) fn key(event: &Value) -> Option<String> {
    text(&event["lmrun"]).or_else(|| text(&event["lmtask"]).map(|t| format!("task:{t}")))
}

/// Add one event; None when it says nothing about a run.
pub(super) fn fold(runs: &mut BTreeMap<String, Run>, event: &Value) -> Option<String> {
    let kind = event["type"].as_str()?;
    if kind != a2a::STATUS_TYPE && kind != a2a::ARTIFACT_TYPE && !cdevents::TYPES.contains(&kind) {
        return None;
    }
    let id = key(event)?;
    let ts = stamp(event["time"].as_str()?)?;
    let run = runs.entry(id.clone()).or_default();
    for (field, name) in [
        (&mut run.task, "lmtask"),
        (&mut run.title, "lmtitle"),
        (&mut run.project, "lmproject"),
        (&mut run.agent, "lmagent"),
        (&mut run.model, "lmmodel"),
        (&mut run.effort, "lmeffort"),
        (&mut run.host, crate::host::LOG_ID),
    ] {
        if field.is_none() {
            *field = text(&event[name]);
        }
    }
    for (field, name) in [
        (&mut run.os_account, crate::tools::LOG_OS),
        (&mut run.account, crate::tools::LOG_ACCOUNT),
    ] {
        // Another program may have written the line.
        if field.is_none() && crate::tools::allowed(name, &event[name]) {
            *field = text(&event[name]);
        }
    }
    let data = &event["data"];
    if kind == a2a::STATUS_TYPE {
        run.status(ts, data);
    } else if kind == a2a::ARTIFACT_TYPE {
        run.artifact(ts, &data["artifact"]);
    } else {
        run.stage(ts, kind, event);
    }
    Some(id)
}

impl Run {
    fn status(&mut self, ts: String, data: &Value) {
        let Some(state) = data["status"]["state"].as_str() else {
            return;
        };
        let word = match state {
            "TASK_STATE_COMPLETED" => Some("completed"),
            "TASK_STATE_FAILED" => Some("failed"),
            "TASK_STATE_CANCELED" => Some("canceled"),
            _ if data["metadata"][END] == LOST => Some(LOST),
            _ => None,
        };
        let current = self.attempts.range(..=ts.clone()).next_back();
        // A real end says more than that none was seen.
        if word == Some(LOST) && current.is_none_or(|(_, a)| a.end.is_some()) {
            return;
        }
        let at = match (state, current) {
            // The state that opens a run: a start of its own each time.
            ("TASK_STATE_SUBMITTED", _) => ts.clone(),
            (_, Some((at, _))) => at.clone(),
            (_, None) => ts.clone(),
        };
        // What explained an earlier start says nothing about a new one.
        if state == "TASK_STATE_SUBMITTED" && current.is_some_and(|(at, _)| *at < ts) {
            self.record = None;
        }
        let attempt = self.attempts.entry(at).or_default();
        attempt.waiting = matches!(
            state,
            "TASK_STATE_INPUT_REQUIRED" | "TASK_STATE_AUTH_REQUIRED"
        );
        attempt.started |= matches!(state, "TASK_STATE_SUBMITTED" | "TASK_STATE_WORKING");
        let usage = &data["metadata"];
        // A sleep ends when the run goes on, or with the run.
        let sleeps = usage[HIBERNATED].as_bool();
        if sleeps == Some(true) {
            attempt.asleep.get_or_insert_with(|| ts.clone());
        } else if (sleeps == Some(false) || word.is_some())
            && let Some(since) = attempt.asleep.take()
        {
            let slept = parse_time(&ts).zip(parse_time(&since));
            let slept = slept.map_or(0, |(now, then)| (now - then).num_milliseconds());
            attempt.slept_ms = attempt.slept_ms.saturating_add(slept.max(0));
        }
        let n = |k: &str| usage[k].as_i64().filter(|n| *n >= 0);
        attempt.input = n("gen_ai.usage.input_tokens").or(attempt.input);
        attempt.output = n("gen_ai.usage.output_tokens").or(attempt.output);
        attempt.cached = n("gen_ai.usage.cache_read.input_tokens").or(attempt.cached);
        attempt.usd = cost(usage).or(attempt.usd.take());
        if let Some(word) = word {
            // Aeon says completed only when the command exited 0.
            attempt.exit = usage["liminal.exit"]
                .as_i64()
                .or((word == "completed").then_some(0));
            attempt.end = Some(ts);
            let cause = self.record.as_ref().and_then(|r| r["cause"].as_str());
            attempt.state = Some(
                match cause {
                    Some(LOST) => LOST,
                    Some("interrupted") => "interrupted",
                    _ => word,
                }
                .into(),
            );
        }
        if self.model.is_none() {
            self.model = text(&usage["gen_ai.request.model"]);
        }
    }

    fn artifact(&mut self, ts: String, artifact: &Value) {
        let part = &artifact["parts"][0];
        let newer = |old: &Option<Lines>| old.as_ref().is_none_or(|l| l.ts <= ts);
        match artifact["name"].as_str() {
            Some("logs") => {
                if let Some(dir) = part["url"].as_str().and_then(folder) {
                    self.log = Some(dir);
                }
            }
            Some("change") if newer(&self.change) => {
                let c = &part["data"];
                self.change = Some(Lines {
                    files: c["files"].as_array().map(|f| f.len() as i64),
                    added: c["added"].as_i64(),
                    removed: c["removed"].as_i64(),
                    ts,
                });
            }
            Some("record") if part["data"].is_object() => {
                let kept = &part["data"];
                // The task may not name them: the command line or the CLI did.
                for (field, keys) in [
                    (&mut self.model, ["model_used", "model_asked"]),
                    (&mut self.effort, ["effort_used", "effort_asked"]),
                ] {
                    if field.is_none() {
                        *field = keys.iter().find_map(|k| text(&kept[*k]));
                    }
                }
                self.record = Some(kept.clone());
            }
            Some("result") if newer(&self.reported) => {
                let c = &part["data"];
                self.smf = text(&c["text"]);
                let found = c["fields"]["files"].as_str().and_then(smf_lines);
                self.reported = found.map(|(files, added, removed)| Lines {
                    ts,
                    files: Some(files),
                    added: Some(added),
                    removed: Some(removed),
                });
            }
            _ => {}
        }
    }

    fn stage(&mut self, ts: String, kind: &str, event: &Value) {
        let data = &event["data"];
        let custom = &data["customData"];
        let content = &data["subject"]["content"];
        let (result, review) = match kind {
            cdevents::CHANGE_MERGED => (Some("landed".into()), None),
            cdevents::CHANGE_ABANDONED => match custom["liminal.reason"].as_str() {
                Some(r) if cdevents::REASONS.contains(&r) => (Some(r.to_owned()), None),
                _ => return,
            },
            cdevents::CHANGE_REVIEWED => (None, Some("reviewed".into())),
            cdevents::TEST_FINISHED => match text(&content["outcome"]) {
                Some(outcome) => (None, Some(outcome)),
                None => return,
            },
            _ => return,
        };
        let change = &custom["liminal.change"];
        let n = |k: &str| change[k].as_i64().filter(|n| *n >= 0);
        let id = text(&event["id"]).unwrap_or_else(|| ts.clone());
        self.stages.insert(
            id,
            Stage {
                result,
                review,
                reason: text(&content["reason"]),
                repo: text(&content["repository"]["id"]).filter(|r| r != "unknown"),
                commit: text(&change["commit"]),
                added: n("added"),
                removed: n("removed"),
                test_lines: n("test_lines"),
                code_lines: n("code_lines"),
                usd: cost(custom),
                at: custom["liminal.at"].as_str().and_then(stamp),
                reviewer: text(&custom["liminal.reviewer"]),
                ts,
            },
        );
    }

    /// The newest start, with its time when that was seen.
    fn last(&self) -> Option<(Option<&str>, &Attempt)> {
        let (at, a) = self.attempts.last_key_value()?;
        Some((a.started.then_some(at.as_str()), a))
    }

    /// The newest start; None for a run no event started, which Aeon knows
    /// only from an outcome (`aeon event`).
    pub(crate) fn begun(&self) -> Option<Begun> {
        let (start, a) = self.last()?;
        Some(Begun {
            task: self.task.clone(),
            project: self.project.clone(),
            agent: self.agent.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
            log: self.log.clone(),
            start: start?.to_owned(),
            end: a.end.clone(),
            lost: a.state.as_deref() == Some(LOST),
            waiting: a.waiting,
            asleep: a.asleep.is_some(),
        })
    }

    pub(super) fn start(&self) -> Option<&str> {
        let (at, a) = self.attempts.first_key_value()?;
        a.started.then_some(at)
    }

    /// The end, once the newest start has ended.
    pub(super) fn end(&self) -> Option<&Attempt> {
        self.last().map(|l| l.1).filter(|a| a.end.is_some())
    }

    /// Seconds worked, over every start; None while one is open or unknown.
    pub(super) fn seconds(&self) -> Option<f64> {
        self.end()?;
        let (mut ms, mut known) = (0, false);
        for (at, a) in &self.attempts {
            // A start that never ended (a killed dispatcher) has no length.
            let Some(end) = a.end.as_ref().filter(|_| a.state.as_deref() != Some(LOST)) else {
                continue;
            };
            known = true;
            if !a.started {
                return None;
            }
            // The time it slept is none of its work.
            ms += (parse_time(end)? - parse_time(at)?).num_milliseconds() - a.slept_ms;
        }
        known.then_some(ms as f64 / 1000.)
    }

    fn sum(&self, field: impl Fn(&Attempt) -> Option<i64>) -> Option<i64> {
        self.attempts
            .values()
            .filter_map(field)
            .reduce(i64::saturating_add)
    }

    pub(super) fn tokens(&self) -> (Option<i64>, Option<i64>, Option<i64>) {
        let input = self.sum(|a| a.input);
        let fresh = input.zip(self.sum(|a| a.cached)).map(|(i, c)| i - c);
        (
            input,
            self.sum(|a| a.output),
            fresh.filter(|fresh| *fresh >= 0),
        )
    }

    /// The cost an outcome event gave, else the sum the run reported.
    pub(crate) fn usd(&self) -> Option<(f64, String)> {
        let stated = self.stages.values().filter(|s| s.usd.is_some());
        if let Some(s) = stated.max_by(|a, b| a.ts.cmp(&b.ts)) {
            return s.usd.clone();
        }
        let mut all = self.attempts.values().filter_map(|a| a.usd.clone());
        let (first, kind) = all.next()?;
        // Costs of different kinds do not add up to one of either.
        all.try_fold((first, kind), |(sum, kind), (usd, k)| {
            (k == kind).then_some((sum + usd, kind))
        })
    }

    /// The stages of one kind in the order they were told.
    fn told(&self, kind: impl Fn(&Stage) -> bool) -> Vec<&Stage> {
        let mut stages: Vec<_> = self.stages.values().filter(|s| kind(s)).collect();
        stages.sort_by(|a, b| a.ts.cmp(&b.ts));
        stages
    }

    /// The newest landing. What it leaves out of its reviewer and its time, an
    /// earlier word on it may have said; another commit is another landing.
    pub(super) fn landing(&self) -> Option<Stage> {
        let mut all = self.told(|s| s.result.as_deref() == Some("landed"));
        let mut newest = all.pop()?.clone();
        for s in all.into_iter().rev() {
            if let (Some(a), Some(b)) = (&newest.commit, &s.commit)
                && !(a.starts_with(b) || b.starts_with(a))
            {
                break;
            }
            newest.at = newest.at.or_else(|| s.at.clone());
            newest.reviewer = newest.reviewer.or_else(|| s.reviewer.clone());
        }
        Some(newest)
    }

    /// The newest outcome event. A run started again after a rejection is
    /// undecided again; a landing stands.
    fn decision(&self) -> Option<&Stage> {
        let stages = self.stages.values().filter(|s| s.result.is_some());
        let newest = stages.max_by(|a, b| a.ts.cmp(&b.ts))?;
        let last = self.last().and_then(|(at, _)| at);
        let again = last.is_some_and(|at| at > newest.ts.as_str());
        (!again || newest.result.as_deref() == Some("landed")).then_some(newest)
    }

    /// The run's result and when that was said: [`Self::decision`], else
    /// failed when Aeon saw the run fail or be canceled. A run a person
    /// stopped is no failure: like a lost one it is neither.
    pub(super) fn outcome(&self) -> Option<(&str, &str)> {
        if let Some(s) = self.decision() {
            return Some((s.result.as_deref()?, &s.ts));
        }
        let a = self.end()?;
        let asked = self
            .record
            .as_ref()
            .is_some_and(|r| r["cause"] == "stopped");
        let failed = match a.state.as_deref() {
            Some("failed") => true,
            Some("canceled") => !asked,
            _ => false,
        };
        failed.then_some(("failed", a.end.as_deref()?))
    }

    pub(super) fn lines(&self) -> Option<&Lines> {
        self.change.as_ref().or(self.reported.as_ref())
    }

    /// This run as the ledger records the reports read.
    pub(super) fn records(&self, id: &str) -> Vec<Value> {
        let record = |event: &str, ts: &str, fields: Value| {
            let mut r = Map::new();
            let base = json!({"event": event, "run_id": id, "ts": ts, "agent": self.agent,
                "task": self.task, "title": self.title, "project": self.project,
                "model": self.model, "effort": self.effort, "host_id": self.host,
                "os_account": self.os_account, "account": self.account,
                "source": "events"});
            for part in [base, fields] {
                if let Value::Object(part) = part {
                    r.extend(part.into_iter().filter(|(_, v)| !v.is_null()));
                }
            }
            Value::Object(r)
        };
        let mut out = Vec::new();
        if let Some(at) = self.start() {
            out.push(record("start", at, json!({})));
        }
        // Only an exact cost is money spent; a share or an estimate is not.
        let mut usd = self.usd().filter(|u| u.1 == "exact").map(|u| u.0);
        if let Some(a) = self.end() {
            let (input, output, fresh) = self.tokens();
            let tokens = (input.is_some() || output.is_some()).then(|| {
                let mut t = Map::new();
                for (k, v) in [("in", input), ("out", output), ("fresh_in", fresh)] {
                    if let Some(v) = v {
                        t.insert(k.into(), v.into());
                    }
                }
                Value::Object(t)
            });
            let lines = self.lines();
            let mut end = record(
                "end",
                a.end.as_deref().unwrap_or_default(),
                json!({"exit": a.exit, "duration_s": self.seconds(), "tokens": tokens,
                    "files": lines.and_then(|l| l.files),
                    "lines_added": lines.and_then(|l| l.added),
                    "lines_deleted": lines.and_then(|l| l.removed),
                    "reason": a.state.as_deref().filter(|s| *s == LOST),
                    "cost_usd": usd.take()}),
            );
            if let Some(kept) = &self.record {
                for key in crate::run::record::FIELDS {
                    if !kept[key].is_null() {
                        end[key] = kept[key].clone();
                    }
                }
            }
            out.push(end);
        }
        for s in self.told(|s| s.review.is_some()) {
            out.push(record(
                "verdict",
                &s.ts,
                json!({"verdict": "reviewed", "outcome": s.review, "reviewer": s.reviewer,
                    "reasons": s.reason.as_ref().map(|r| [r])}),
            ));
        }
        if let Some(s) = self.landing() {
            out.push(record(
                "outcome",
                s.when(),
                json!({"result": "landed", "repo": s.repo, "commit": s.commit,
                    "reviewer": s.reviewer, "reported": s.at.as_ref().map(|_| &s.ts),
                    "landed_added": s.added, "landed_removed": s.removed,
                    "test_lines": s.test_lines, "code_lines": s.code_lines,
                    "cost_usd": usd.take()}),
            ));
        }
        if let Some((result, ts)) = self.outcome().filter(|o| o.0 != "landed") {
            let reviewer = self.decision().and_then(|s| s.reviewer.as_ref());
            out.push(record(
                "outcome",
                ts,
                json!({"result": result, "reviewer": reviewer, "cost_usd": usd.take()}),
            ));
        }
        out
    }
}

/// Fold a whole log.
pub(crate) fn runs(events: &[Value]) -> BTreeMap<String, Run> {
    let mut runs = BTreeMap::new();
    for e in events {
        fold(&mut runs, e);
    }
    runs
}
