// SPDX-License-Identifier: BSD-3-Clause
//! What the panel of the details says of the row that is picked.
use super::{
    super::{
        Snapshot, Time, accounts, ended,
        jobs::{self, Now, Pick},
        label,
        panels::{self, Inspected, Kind, Panel, State, Step},
        runs::Run,
    },
    Board,
    data::{brief, mood, tokens},
    since,
};
use crate::words;
use serde_json::Value;
use std::time::Duration;

impl Snapshot {
    pub(super) fn inspected(
        &self,
        board: &Board,
        now: &Now,
        pick: &Pick,
        more: &[String],
    ) -> Option<Inspected> {
        let mut of = match pick {
            Pick::Job(p, id) => {
                let gone = board
                    .gone
                    .iter()
                    .find(|g| g.job.id == *id && g.job.provider == *p);
                match gone.filter(|_| board.panel == Panel::Events) {
                    Some(g) => {
                        let mut of = self.inspected_job(&g.job, None);
                        let (word, ink) = Kind::Ended.shown();
                        let note = words::ago(since(self.now, g.at));
                        of.state = Some((word.into(), ink, note));
                        of.why = "Seen by this view; no record says how it ended.".into();
                        of
                    }
                    None => {
                        let mut of = self.inspected_job(now.job(p, id)?, Some(now));
                        of.more = more.to_vec();
                        of.table = self.view.procs.table.clone();
                        of
                    }
                }
            }
            Pick::Record(p, id) => self.inspected_record(p, id),
            Pick::Host(id) => self.inspected_writer(id, None),
            Pick::Writer(id, agent) => self.inspected_writer(id, Some(agent)),
            Pick::Provider(name) => {
                let mut of = self.inspected_provider(now, name);
                of.more = more.iter().skip(1).cloned().collect();
                of.table = self.view.procs.table.clone();
                of
            }
            _ => {
                let mut lines = more.iter();
                Inspected {
                    what: "details".into(),
                    name: lines.next().cloned().unwrap_or_default(),
                    more: lines.cloned().collect(),
                    sums: self.sums(now, pick),
                    table: self.view.procs.table.clone(),
                    ..Inspected::default()
                }
            }
        };
        if let (Some(log), Some((read, words))) = (self.open_log(pick), &board.words)
            && log == *read
            && let Some(words) = words
        {
            of.last.clone_from(&words.last);
            let ago = |at: Time| words::largest(since(self.now, at));
            let steps = words.steps.iter();
            of.steps = steps
                .map(|(at, text)| Step {
                    ago: at.map(ago).unwrap_or_default(),
                    text: text.clone(),
                    ..Step::default()
                })
                .collect();
        }
        Some(of)
    }

    pub(super) fn inspected_job(&self, job: &Run, lives: Option<&Now>) -> Inspected {
        let (kind, why) = job.kind();
        let chat = kind == "CHAT";
        let state = State {
            word: job.state.clone(),
            mood: mood(&job.state),
        };
        let (word, ink) = state.shown();
        let time = job.elapsed.map(|s| Duration::from_secs(s.max(0) as u64));
        let mut facts = vec![("Agent", job.who.replace('\u{b7}', " "))];
        if let (None, Some(time)) = (lives, time) {
            facts.push(("Ran", words::span(time)));
        }
        if lives.is_some() {
            let waits = if job.waits {
                ", waits for a command it started"
            } else {
                ""
            };
            facts.push(("Real time", words::age(job.total())));
            facts.push(("CPU time", words::processor(job.cpu_ms)));
            facts.push(("Worked", words::age(job.worked)));
            facts.push(("Rested", format!("{}{waits}", words::age(job.rested()))));
        }
        if let Some(o) = &job.origin {
            facts.push(("Started", o.word.into()));
        }
        if let Some(now) = lives {
            let pick = Pick::Job(job.provider.clone(), job.id.clone());
            if let Some(sum) = jobs::total(self, now.trees(self, &pick)) {
                let [cpu, memory, ..] = sum.cells();
                let shared = if job.inside() {
                    ", with its session"
                } else {
                    ""
                };
                facts.push(("Uses", format!("{cpu} CPU, {memory}{shared}")));
            }
        }
        if let Some(n) = job.tokens {
            facts.push(("Tokens", tokens(n)));
        }
        let change = job
            .worktree
            .as_ref()
            .and_then(|t| self.run_lines.get(t)?.as_ref());
        if let Some(c) = change {
            let shared = match c.jobs {
                0 | 1 => String::new(),
                n => format!(", shared by {n} jobs"),
            };
            facts.push(("Lines", format!("+{} -{}{shared}", c.added, c.removed)));
        }
        facts.push((
            "Kind",
            format!("{}: {why}", if chat { "chat" } else { "task" }),
        ));
        Inspected {
            what: if chat { "chat" } else { "task" }.into(),
            name: if chat { String::new() } else { kind },
            title: job.name().unwrap_or_default(),
            state: Some((
                word,
                ink,
                time.map_or(String::new(), |t| format!("for {}", words::span(t))),
            )),
            facts,
            ..Inspected::default()
        }
    }

    pub(in crate::live) fn inspected_record(&self, provider: &str, id: &str) -> Inspected {
        let index = &self.strikes.feedback;
        let r = index.runs.get(id).unwrap_or(&Value::Null);
        let text = |key: &str| r[key].as_str().map(str::trim).filter(|s| !s.is_empty());
        let kind = self.outcome(id, r);
        let (word, ink) = kind.shown();
        let ago = index.ended(id).map(|t| words::ago(since(self.now, t)));
        let mut facts = Vec::new();
        let agent = text("agent").unwrap_or(brief(provider));
        let model = text("model_used").or(text("model")).unwrap_or_default();
        let effort = text("effort_used").or(text("effort")).unwrap_or_default();
        facts.push((
            "Agent",
            label(format!("{agent} {model} {effort}").trim(), 120),
        ));
        if let Some(s) = r["duration_s"].as_f64().filter(|s| *s >= 0. && *s < 1e9) {
            facts.push(("Ran", words::span(Duration::from_secs_f64(s))));
        }
        let n = |key: &str| r["tokens"][key].as_u64();
        if let Some(both) = n("in").zip(n("out")) {
            facts.push(("Tokens", tokens(both)));
        }
        if let Some(usd) = r["cost_usd"].as_f64().or(r["usd"].as_f64()) {
            facts.push(("Cost", format!("${usd:.4}")));
        }
        let lines = |key: &str| r[key].as_u64();
        if let Some((more, less)) = lines("landed_added").zip(lines("landed_removed")) {
            facts.push(("Landed", format!("+{more} -{less} lines")));
        } else if r["landed"] == true {
            facts.push(("Landed", "yes".into()));
        }
        let reported = text("reported").and_then(|t| t.parse::<Time>().ok());
        if let Some(at) = reported {
            facts.push(("Reported", at.format("%a %d %b %H:%M UTC").to_string()));
        }
        if let Some(by) = ended::reviewed(r) {
            facts.push(("Review", by));
        } else if r["landed"] == true {
            facts.push(("Review", "no review recorded".into()));
        }
        match r["pass"].as_bool() {
            Some(true) => facts.push(("Check", "passed".into())),
            Some(false) => facts.push(("Check", "not passed".into())),
            None => {}
        }
        if let Some(cause) = text("cause").filter(|c| *c != "ok") {
            facts.push(("Cause", label(cause, 80)));
            facts.push(("Next", crate::cause::next(cause).into()));
        }
        if let Some(at) = index.ended(id) {
            facts.push(("Ended", at.format("%a %d %b %H:%M UTC").to_string()));
        }
        facts.push(("Run", label(id, 200)));
        let why = match kind {
            Kind::Struck => self.strikes.why(id),
            _ => text("cause_line").map(str::to_owned),
        };
        let clean = |t: &str| {
            let t = crate::secrets::blank(t);
            t.replace(char::is_control, " ").trim().to_owned()
        };
        let known = index.problem(r);
        let last = text("stdout_tail")
            .or(text("error"))
            .or(text("stderr_tail"));
        Inspected {
            what: "task".into(),
            name: ended::named(id, r),
            title: ended::called(id, r),
            state: Some((word.into(), ink, ago.unwrap_or_default())),
            why: why.map(|w| clean(&w)).unwrap_or_default(),
            facts,
            last: last.map(clean).unwrap_or_default(),
            more: known.into_iter().collect(),
            ..Inspected::default()
        }
    }

    pub(super) fn inspected_provider(&self, now: &Now, name: &str) -> Inspected {
        let p = self.balance(name);
        let usage = jobs::usage(self, name);
        let mut facts = Vec::new();
        let left = p.money.clone().or(p.left.map(words::percent));
        facts.push(("Left", left.unwrap_or_else(|| "not known".into())));
        let (words, _) = panels::pace(&p);
        if let Some(even) = p.even.filter(|_| p.left.is_some()) {
            facts.push(("Pace", format!("{words}, even is {}", words::percent(even))));
        }
        let reset = usage.and_then(|u| u.reset);
        if let (Some(left), Some(reset)) = (p.left, reset) {
            let to = since(reset, self.now);
            let week = Duration::from_secs(7 * 86_400);
            let gone = week.saturating_sub(to).as_secs_f64();
            // A target can end it earlier, and with something left.
            let target = usage.and_then(|u| u.target.as_ref());
            let kept = target.map_or(0., |t| 1. - t.used / 100.);
            let (end, until) = match target.filter(|t| t.ends_effective < reset) {
                Some(t) => ("target", since(t.ends_effective, self.now)),
                None => ("reset", to),
            };
            let free = (left - kept).max(0.);
            let lasts = (left < 1. && gone > 0.).then(|| gone * free / (1. - left));
            if let Some(lasts) = lasts.filter(|s| *s < 1e9) {
                let lasts = Duration::from_secs_f64(lasts);
                facts.push((
                    "At this use",
                    match lasts < until {
                        true => format!("ends {} before the {end}", words::largest(until - lasts)),
                        false => format!("lasts until the {end}"),
                    },
                ));
            }
            let when = reset.format("%a %H:%M UTC");
            facts.push(("Reset", format!("{when}, in {}", words::span(to))));
        }
        if let Some(ends) = usage.and_then(|u| u.eta.clone()) {
            facts.push(("At this use", ends));
        }
        let target = usage.and_then(|u| u.target.as_ref());
        facts.extend(target.map(|t| ("Target", t.say(self.now))));
        let next = accounts::cell(self, name);
        let next = match next.starts_with(|c: char| c.is_ascii_digit()) {
            true => format!("read again in {next}"),
            false => next,
        };
        let next = match accounts::nickname(name) {
            Some(own) => format!("{own}, {next}"),
            None => next,
        };
        facts.push(("Account", next));
        facts.extend(jobs::reading_note(self, name).map(|n| ("Reading", n)));
        // What runs has its sums under the name, where they do not scroll.
        let sums = self.sums(now, &Pick::Provider(name.to_owned()));
        if sums.is_none() {
            facts.extend(jobs::last_seen(self, name).map(|r| ("Running", r)));
        }
        Inspected {
            what: "provider".into(),
            title: name.to_owned(),
            sums,
            facts,
            ..Inspected::default()
        }
    }

    /// CPU, memory and the number of the processes of a row, all together;
    /// None where nothing of it runs.
    fn sums(&self, now: &Now, pick: &Pick) -> Option<[String; 3]> {
        let sum = jobs::total(self, now.trees(self, pick))?;
        let cpu = sum.cells()[0].clone();
        let memory = sum.memory().map_or("-".into(), |(bytes, all)| {
            let part = if all { "" } else { "*" };
            format!("{}{part}", words::gigabytes(bytes as f64))
        });
        Some([cpu, memory, sum.members.to_string()])
    }
}
