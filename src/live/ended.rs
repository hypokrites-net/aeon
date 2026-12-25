// SPDX-License-Identifier: BSD-3-Clause
//! The finished runs of the records: which the table still shows, what it
//! calls them, and the list of those that are left out or lack something.
use super::{Snapshot, Time, label, panes, runs};
use crate::names::agent_name;
use crate::strike::{NO_AGENT, Strikes};
use serde_json::Value;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// How long a finished run keeps its line, in seconds after its end.
const SHOWN: i64 = 300;
/// The details of a provider name this many of its finished runs.
const LISTED: usize = 20;

fn text<'a>(r: &'a Value, key: &str) -> Option<&'a str> {
    r[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

/// The number of a task before its name, as in `T1::Shop`: a word of letters and digits.
pub(super) fn number(task: &str) -> Option<&str> {
    let id = task.split("::").next()?.trim();
    let word = id.len() <= 16
        && id.starts_with(|c: char| c.is_ascii_alphabetic())
        && id.contains(|c: char| c.is_ascii_digit())
        && id.chars().all(|c| c.is_ascii_alphanumeric());
    word.then_some(id)
}

/// At most `n` characters, the last three dots where more is left out.
fn short(title: &str, n: usize) -> String {
    match title.chars().count() > n {
        true => format!("{}...", label(title, n - 3).trim_end()),
        false => label(title, n),
    }
}

/// What the screen calls a run: its task's number, else its title, else the
/// start of its ID.
pub(super) fn named(id: &str, r: &Value) -> String {
    let task = text(r, "task");
    if let Some(n) = task.and_then(number) {
        return n.to_owned();
    }
    match text(r, "title").or(task) {
        Some(title) => short(title, 40),
        None => label(id, 8),
    }
}

/// What it is called, as far as [`named`] does not say so already.
pub(super) fn called(id: &str, r: &Value) -> String {
    let name = named(id, r);
    let title = label(text(r, "title").unwrap_or_default(), 200);
    match title.starts_with(&name) {
        true => runs::without(&title, &name),
        false => title,
    }
}

/// `T1: parser`, where a run of this name is called something, too.
fn with_title(name: String, id: &str, r: &Value) -> String {
    let title = match text(r, "task").and_then(number) {
        Some(_) => called(id, r),
        // The title is the name.
        None => String::new(),
    };
    match title.is_empty() {
        true => name,
        false => format!("{name}: {title}"),
    }
}

/// What its records say of a review.
pub(super) fn reviewed(r: &Value) -> Option<String> {
    match &r["reviewed"] {
        Value::String(by) => Some(format!("reviewed by {}", label(by, 60))),
        Value::Bool(true) => Some("reviewed, by whom is not recorded".into()),
        _ => None,
    }
}

/// One provider's finished runs: first those to review, then the newest.
#[derive(Default)]
pub(super) struct Finished {
    pub ids: Vec<String>,
    /// How many of them do not count.
    pub left_out: usize,
}

/// The runs of the records in the order the view asks for them. There may be
/// very many, and each key and each frame asks: this is made once for the
/// records that were read.
#[derive(Default)]
pub(super) struct Past {
    strikes: Arc<Strikes>,
    /// The provider of each agent that the records name.
    providers: BTreeMap<String, String>,
    finished: BTreeMap<String, Finished>,
    /// Those whose end no record tells.
    pub open: Vec<String>,
}

impl Past {
    fn new(s: &Snapshot) -> Self {
        let mut past = Self {
            strikes: s.strikes.clone(),
            ..Self::default()
        };
        let index = &s.strikes.feedback;
        let waiting = index.pending.values().filter_map(|p| p["run_id"].as_str());
        let waiting: BTreeSet<_> = waiting.collect();
        for (id, r) in &index.runs {
            let ended = r["finished"] == true;
            if !ended {
                past.open.push(id.clone());
            }
            // One that names no agent has no provider.
            let Some(name) = text(r, "agent") else {
                continue;
            };
            if !ended && !waiting.contains(id.as_str()) {
                continue;
            }
            if !past.providers.contains_key(name) {
                let provider = s.provider_of(name);
                past.finished.entry(provider.clone()).or_default();
                past.providers.insert(name.to_owned(), provider);
            }
            if let Some(of) = past.finished.get_mut(&past.providers[name]) {
                of.ids.push(id.clone());
                of.left_out += usize::from(s.strikes.has(id));
            }
        }
        let order = |id: &String| (!waiting.contains(id.as_str()), Reverse(index.ended(id)));
        for of in past.finished.values_mut() {
            of.ids.sort_by_cached_key(order);
        }
        past
    }

    /// Whether it is of the records of this snapshot, and its agents still
    /// have the providers they had.
    fn fits(&self, s: &Snapshot) -> bool {
        let same = |(name, provider): (&String, &String)| s.provider_of(name) == *provider;
        Arc::ptr_eq(&self.strikes, &s.strikes) && self.providers.iter().all(same)
    }

    pub fn of(&self, provider: &str) -> &[String] {
        self.finished.get(provider).map_or(&[], |of| &of.ids)
    }

    pub fn each(&self) -> impl Iterator<Item = (&String, &Finished)> {
        self.finished.iter()
    }

    pub fn left_out(&self, provider: &str) -> usize {
        self.finished.get(provider).map_or(0, |of| of.left_out)
    }
}

impl Snapshot {
    pub(super) fn past(&self) -> Arc<Past> {
        let mut kept = self.past.borrow_mut();
        if !kept.fits(self) {
            *kept = Arc::new(Past::new(self));
        }
        kept.clone()
    }

    fn run(&self, id: &str) -> &Value {
        self.strikes.feedback.runs.get(id).unwrap_or(&Value::Null)
    }

    pub(super) fn waits(&self, id: &str) -> bool {
        let mut all = self.strikes.feedback.pending.values();
        all.any(|p| p["run_id"] == id)
    }

    /// The provider of an agent that a record names.
    pub(super) fn provider_of(&self, name: &str) -> String {
        let mut recorded = self.recorded.iter();
        match recorded.find(|a| a.name.eq_ignore_ascii_case(name)) {
            Some(a) => super::feed::title(&a.client, &a.host, name),
            None => {
                let agent = agent_name(name);
                super::feed::title(&agent.to_ascii_lowercase(), "", &agent)
            }
        }
    }

    /// Whether it ended that long ago, or nobody knows when: so did all that
    /// follow it, but for those to review.
    fn older(&self, id: &str, seconds: i64) -> bool {
        let end = self.strikes.feedback.ended(id);
        end.is_none_or(|t| (self.now - t).num_seconds() >= seconds)
    }

    /// A clock that is a little behind the record's hides nothing.
    fn just_ended(&self, id: &str) -> bool {
        let end = self.strikes.feedback.ended(id);
        end.is_some_and(|t: Time| (self.now - t).num_seconds().abs() < SHOWN)
    }

    /// Those with a line of their own: the newest to review, and the last one
    /// that ended while that is still news.
    pub(super) fn ended_rows<'a>(&self, past: &'a [String]) -> Vec<&'a str> {
        let first = past.first().filter(|id| self.waits(id));
        let ended = past.iter().skip_while(|id| self.waits(id));
        let mut new = ended.take_while(|id| !self.older(id, SHOWN));
        let last = new.find(|id| self.just_ended(id));
        first.into_iter().chain(last).map(String::as_str).collect()
    }

    /// Whether the task of a finished run has a number.
    pub(super) fn numbered(&self, id: &str) -> bool {
        text(self.run(id), "task").and_then(number).is_some()
    }

    /// Whether its finished runs alone keep a provider in the table.
    pub(super) fn of_today(&self, past: &[String]) -> bool {
        const NEAR: i64 = 48 * 3600;
        let today = self.now.date_naive();
        let mut near = past
            .iter()
            .take_while(|id| self.waits(id) || !self.older(id, NEAR));
        near.any(|id| {
            let end = self.strikes.feedback.ended(id);
            end.map(|t| t.date_naive()) == Some(today) || self.waits(id) || self.just_ended(id)
        })
    }

    /// What the table calls this run of a provider's; a second one of the
    /// same name beside it is `T1 (2)`.
    pub(super) fn ended_name(&self, id: &str, shown: &[&str]) -> String {
        let name = named(id, self.run(id));
        let before = shown.iter().take_while(|other| **other != id);
        match before.filter(|o| named(o, self.run(o)) == name).count() {
            0 => name,
            n => format!("{name} ({})", n + 1),
        }
    }

    fn ended_word(&self, id: &str) -> &'static str {
        if self.waits(id) {
            "Review"
        } else if self.strikes.has(id) {
            "Struck"
        } else {
            "Finished"
        }
    }

    /// How long ago it ended by its record: in seconds as long as a finished
    /// run shows. A clock that is behind the record's says 0.
    fn ago(&self, id: &str) -> Option<String> {
        let old = self.now - self.strikes.feedback.ended(id)?;
        Some(match old.num_seconds() {
            s if s <= SHOWN => format!("{}s ago", s.max(0)),
            _ => format!("{} ago", crate::agents::usage::age(old)),
        })
    }

    /// Its line, the time last. Where that is too wide the name gives way.
    fn ended_line(&self, id: &str, shown: &[&str], room: usize) -> String {
        let word = self.ended_word(id);
        let mut name = with_title(self.ended_name(id, shown), id, self.run(id));
        let Some(ago) = self.ago(id) else {
            return format!("{word} {name}");
        };
        let room = room.saturating_sub(word.len() + ago.len() + 3);
        if name.chars().count() > room {
            name = match room {
                0..=6 => label(&name, room).trim_end().to_owned(),
                _ => short(&name, room),
            };
        }
        format!("{word} {name}  {ago}")
    }

    pub(super) fn record_lines(
        &self,
        id: &str,
        shown: &[&str],
        indent: usize,
        width: usize,
    ) -> Vec<String> {
        let mut lines = vec![];
        let head = self.ended_line(id, shown, width.saturating_sub(indent));
        panes::indented(&mut lines, &head, indent, width);
        let problem = self.strikes.feedback.problem(self.run(id));
        for note in self.strikes.why(id).into_iter().chain(problem) {
            panes::indented(&mut lines, &label(&note, 1050), indent + 2, width);
        }
        lines
    }

    /// The details of a finished run: the ID that strike and flag use, too.
    pub(super) fn record_facts(&self, provider: &str, id: &str) -> Vec<String> {
        let past = self.past();
        let shown = self.ended_rows(past.of(provider));
        let mut lines = self.record_lines(id, &shown, 0, usize::MAX);
        lines.insert(1, format!("Run {}", label(id, 256)));
        lines.insert(2, self.record_line(id));
        lines
    }

    /// Task, agent, model, review and end of a run, as far as its records say.
    pub(super) fn record_line(&self, id: &str) -> String {
        let r = self.run(id);
        let mut parts = vec![format!("Task {}", text(r, "task").unwrap_or("-"))];
        parts.push(text(r, "agent").unwrap_or(NO_AGENT).to_owned());
        parts.extend(
            text(r, "model_used")
                .or(text(r, "model"))
                .map(str::to_owned),
        );
        parts.extend(reviewed(r));
        if let Some(end) = self.strikes.feedback.ended(id) {
            parts.push(format!("ended {} UTC", end.format("%Y-%m-%d %H:%M")));
        }
        label(&parts.join("  "), 400)
    }

    /// A provider's finished runs, for its details.
    pub(super) fn ended_list(&self, provider: &str) -> Vec<String> {
        let past = self.past();
        let past = past.of(provider);
        if past.is_empty() {
            return vec![];
        }
        let mut lines = vec![format!("Finished runs {}", past.len())];
        lines.extend(past.iter().take(LISTED).map(|id| {
            let end = self.strikes.feedback.ended(id);
            let end = end.map_or("-".into(), |t| t.format("%Y-%m-%d %H:%M").to_string());
            let r = self.run(id);
            let name = with_title(named(id, r), id, r);
            format!("{} {name}  {end}  {}", self.ended_word(id), label(id, 256))
        }));
        if past.len() > LISTED {
            let all = past.len();
            lines.push(format!(
                "runs 1-{LISTED} of {all} · Strike goes through all of them"
            ));
        }
        lines
    }
}

#[cfg(test)]
#[path = "ended_tests.rs"]
mod tests;
