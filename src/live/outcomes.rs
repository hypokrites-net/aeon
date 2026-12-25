// SPDX-License-Identifier: BSD-3-Clause
//! The runs behind the counts of the first line: a window that lists those of
//! one count, each with a line that sums it up. The count and the list are
//! read from the same [`Outcomes`], so they never differ, and no frame reads
//! the ledger for them.
use super::{
    Snapshot, Time,
    board::since,
    ended, jobs,
    keys::{self, Act},
    label,
    panels::{self, Hit, Ink, Inspected, Ran, Rect, Runs},
    panes,
};
use crate::names::agent_name;
use crate::{
    ledger::own::{At, Fact, Facts, Outcome, Split, between},
    run::explain,
    store::kept::{Kept, database},
    strike::{NO_AGENT, Strikes},
    words, zone,
};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
    sync::Arc,
    time::Duration,
};

const NO_REASON: &str = "no reason recorded";
/// From this width on a landing without a name has one line.
const WIDE: usize = 100;
/// How many reasons, and how many agents, the heading names.
const NAMED: usize = 4;

/// How each run ended and what that counts as. Made with a look, once for
/// the records that were read.
#[derive(Default)]
pub(super) struct Outcomes {
    facts: Arc<Facts>,
    strikes: Arc<Strikes>,
    split: Split,
    /// Of each run in `facts`.
    agents: Vec<String>,
    /// Whether its records call it something beside its number, and whether
    /// that number, or what stands for it, is short.
    names: Vec<(bool, bool)>,
    /// Why it failed or was lost, in short and in full.
    reasons: HashMap<usize, (String, String)>,
    /// The newest landing of each task.
    landings: HashMap<String, At>,
}

impl Outcomes {
    /// Those of these records: the same ones, as long as nothing changed.
    pub fn of(self: &Arc<Self>, facts: &Arc<Facts>, strikes: &Arc<Strikes>) -> Arc<Self> {
        if Arc::ptr_eq(&self.facts, facts) && Arc::ptr_eq(&self.strikes, strikes) {
            return self.clone();
        }
        let split = facts.split(strikes);
        let record = |f: &Fact| strikes.feedback.runs.get(&f.id);
        let agent = |f: &Fact| {
            let told = record(f).and_then(|r| r["agent"].as_str());
            let name = told.or(f.agent.as_deref()).unwrap_or_default();
            agent_name(name)
        };
        let mut reasons = HashMap::new();
        for what in [Outcome::Failed, Outcome::Lost] {
            for at in split.of(what).unwrap_or_default() {
                let f = &facts.runs[at.run];
                let why = reason(what, f, record(f).unwrap_or(&Value::Null));
                reasons.insert(at.run, why);
            }
        }
        let mut landings = HashMap::new();
        for at in split.of(Outcome::Landed).unwrap_or_default() {
            let f = &facts.runs[at.run];
            if let Some(task) = number(f, record(f)) {
                landings.entry(task.to_owned()).or_insert(*at);
            }
        }
        Arc::new(Self {
            agents: facts.runs.iter().map(agent).collect(),
            names: (facts.runs.iter())
                .map(|f| match record(f) {
                    Some(r) => names(&f.id, r),
                    None => names(&f.id, &json!({"task": f.task})),
                })
                .collect(),
            reasons,
            facts: facts.clone(),
            strikes: strikes.clone(),
            split,
            landings,
        })
    }

    /// The same runs after a decision about one of them.
    pub fn judged(self: &Arc<Self>, strikes: &Arc<Strikes>) -> Arc<Self> {
        self.of(&self.facts, strikes)
    }

    fn fact(&self, id: &str) -> Option<usize> {
        let runs = &self.facts.runs;
        runs.binary_search_by(|f| f.id.as_str().cmp(id)).ok()
    }

    /// How it ended by the tables, or by its record `r` where they do not
    /// have that yet.
    pub fn known(&self, id: &str, r: &Value) -> Cow<'_, Fact> {
        let fact = self.fact(id).map(|i| &self.facts.runs[i]);
        match fact.filter(|f| f.end.is_some() || f.decided.is_some()) {
            Some(fact) => Cow::Borrowed(fact),
            None => Cow::Owned(Fact {
                id: id.to_owned(),
                exit: r["exit"].as_i64(),
                landed: r["landed"] == true,
                decided: r["result"].as_str().map(str::to_owned),
                how: r["how"].as_str().map(str::to_owned),
                ..Fact::default()
            }),
        }
    }
}

/// How the runs ended, by the tables, kept from one look to the next.
#[derive(Default)]
pub(super) struct Ends {
    facts: Kept<Option<Arc<Facts>>>,
    outcomes: Arc<Outcomes>,
}

impl Ends {
    /// Read again only when the tables changed. Without tables the events
    /// say it; without strikes nobody can.
    pub fn read(
        &mut self,
        state: Option<&Path>,
        tables: impl Fn(&Path) -> Option<Facts>,
        events: impl FnOnce() -> Arc<Facts>,
        strikes: &Option<Arc<Strikes>>,
    ) -> Arc<Outcomes> {
        let facts = state.and_then(|dir| {
            let files = database(&crate::store::ledger_db(dir));
            let read = || tables(dir).map(Arc::new);
            self.facts.get(files, String::new(), read).clone()
        });
        if facts.is_none() {
            // Perhaps only for a moment: look again next time.
            self.facts = Kept::default();
        }
        let facts = facts.unwrap_or_else(events);
        self.outcomes = match strikes {
            Some(strikes) => self.outcomes.of(&facts, strikes),
            None => Arc::default(),
        };
        self.outcomes.clone()
    }
}

/// `T1` of a run of `T1::Shop`: not every record names the project.
fn number<'a>(f: &'a Fact, r: Option<&'a Value>) -> Option<&'a str> {
    let told = r.and_then(|r| r["task"].as_str());
    let task = told.or(f.task.as_deref())?.split("::").next()?.trim();
    (!task.is_empty()).then_some(task)
}

/// What a run is called, else its project; empty where its number says all.
fn name(id: &str, r: &Value) -> String {
    let title = ended::called(id, r);
    let project = || Some(r["task"].as_str()?.split_once("::")?.1.trim());
    match title.is_empty() {
        true => project().map_or(String::new(), |p| label(p, 200)),
        false => title,
    }
}

/// Whether it has a [`name`], and whether what stands before that is short.
fn names(id: &str, r: &Value) -> (bool, bool) {
    let short = ended::named(id, r).chars().count() <= 16;
    (!name(id, r).is_empty(), short)
}

/// Why a run failed or was lost: a word or two to count by, then the line.
/// Only what its records say; [`explain`] reads them the same way.
fn reason(what: Outcome, f: &Fact, r: &Value) -> (String, String) {
    if what == Outcome::Lost {
        let short = "ended without a word";
        return (
            short.into(),
            format!("{short}: its process was gone, and how it ended is not known"),
        );
    }
    let mut known = r.as_object().cloned().unwrap_or_default();
    if let Some(exit) = f.exit {
        known.entry("exit").or_insert(exit.into());
    }
    let exit = known.get("exit").and_then(Value::as_i64);
    let (cause, line) = explain::why(&known, false, exit.is_some() || f.end.is_some());
    let line = plain(&line);
    let low = line.to_lowercase();
    let code = exit.map(|n| format!("exit code {n}"));
    let memory = [
        "out of memory",
        "outofmemory",
        "not enough memory",
        "memory allocation of",
    ];
    let short = match cause.as_str() {
        _ if memory.iter().any(|m| low.contains(m)) => "out of memory".into(),
        "limit" => "usage limit".into(),
        "provider" => "provider error".into(),
        "permission" => "permission refused".into(),
        "timeout" if low.contains("no progress") => "no answer".into(),
        "timeout" => "time limit".into(),
        "no change" => "changed nothing".into(),
        "failed" => code.clone().unwrap_or(cause),
        "ok" | "unknown" => {
            // How it ended is no reason why it does not do.
            let code = code.map(|c| format!("{c}, ")).unwrap_or_default();
            return (NO_REASON.into(), format!("{code}{NO_REASON}"));
        }
        _ => plain(&cause),
    };
    let told = line.strip_prefix("stalled: ").unwrap_or(&line);
    let mut text = match told.to_lowercase().contains(&short) {
        _ if told.is_empty() => short.clone(),
        true => told.to_owned(),
        false => format!("{short}: {told}"),
    };
    if let ("no answer" | "time limit", Some(s)) = (short.as_str(), f.seconds) {
        text.push_str(&format!(", stopped after {}", took(s).unwrap_or_default()));
    }
    (short, text)
}

/// Text of a record as it may stand on the screen.
fn plain(text: &str) -> String {
    let text = crate::secrets::blank(text);
    text.replace(char::is_control, " ").trim().to_owned()
}

fn took(seconds: f64) -> Option<String> {
    let known = (0. ..1e9).contains(&seconds);
    known.then(|| words::span(Duration::from_secs_f64(seconds)))
}

/// The start of a commit's number, as git shows it.
fn commit(whole: &str) -> String {
    label(whole.trim(), 7)
}

/// The days that the window shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Span {
    #[default]
    Today,
    Week,
    All,
}

impl Span {
    const ALL: [Self; 3] = [Self::Today, Self::Week, Self::All];

    fn key(self) -> (char, &'static str) {
        match self {
            Self::Today => ('1', "today"),
            Self::Week => ('7', "seven days"),
            Self::All => ('0', "all"),
        }
    }
}

/// The open window. It stays over new readings, on the run it was on.
pub(super) struct Window {
    pub what: Outcome,
    span: Span,
    id: Option<String>,
    at: usize,
    /// The details of the run show.
    pub open: bool,
    /// The first line of them that shows.
    pub offset: usize,
}

/// Which zone the times of the runs are told in.
#[derive(Clone, Copy)]
pub(super) struct Here(pub fn(Time) -> zone::Zone);

impl Default for Here {
    fn default() -> Self {
        Self(zone::here)
    }
}

/// A run of the list.
#[derive(Clone, Copy)]
struct Entry<'a> {
    id: &'a str,
    /// Its place among the facts.
    run: Option<usize>,
    time: Option<Time>,
}

/// The letter of a count, which is one of its own word.
pub(super) fn letter(what: Outcome) -> char {
    keys::code(Act::Runs(what)).map_or(' ', char::from)
}

fn icon(provider: &str) -> &'static str {
    match provider.split(' ').next().unwrap_or_default() {
        "Claude" => "✻",
        "Codex" => "◎",
        "Grok" => "ø",
        "Gemini-AG" => "◆",
        jobs::ROUTER => "≡",
        _ => "•",
    }
}

/// Rows, what a click on them does, and the first run that is in sight.
pub(super) type Screen = (Vec<String>, Vec<(Rect, Hit)>, usize);

/// Each of these with how many there are, the most first; what is beyond some
/// is only counted.
fn tally<'a>(names: impl Iterator<Item = &'a str>, say: fn(&str, usize) -> String) -> String {
    let mut all = BTreeMap::<&str, usize>::new();
    names.for_each(|name| *all.entry(name).or_default() += 1);
    let mut all: Vec<_> = all.into_iter().collect();
    all.sort_by_key(|(_, n)| Reverse(*n));
    let rest: usize = all.iter().skip(NAMED).map(|(_, n)| n).sum();
    let named = all.iter().take(NAMED).map(|(name, n)| say(name, *n));
    let others = (rest > 0).then(|| say("other", rest));
    named.chain(others).collect::<Vec<_>>().join(", ")
}

impl Snapshot {
    /// The runs of one count; None: nothing ever reported one.
    fn counted(&self, what: Outcome, span: Span) -> Option<Vec<Entry<'_>>> {
        let all = &self.outcomes;
        let list = all.split.of(what)?;
        let today = self.now.date_naive();
        let list = match span {
            Span::Today => between(list, today, today),
            Span::Week => between(list, today - chrono::Days::new(6), today),
            Span::All => list,
        };
        let entry = |at: &At| Entry {
            id: &all.facts.runs[at.run].id,
            run: Some(at.run),
            time: at.time,
        };
        let mut list: Vec<_> = list.iter().map(entry).collect();
        if (what, span) == (Outcome::LeftOut, Span::All) {
            // Those whose end nobody knows, then those that lack an agent.
            let index = &self.strikes.feedback;
            let have: BTreeSet<_> = list.iter().map(|e| e.id).collect();
            let left = self.strikes.ids().filter(|id| !have.contains(id));
            let nameless = index.nameless().map(|(id, _)| id.as_str());
            let nameless = nameless.filter(|id| !self.strikes.has(id));
            let more = left.chain(nameless).map(|id| Entry {
                id,
                run: all.fact(id),
                time: index.ended(id),
            });
            list.extend(more);
        }
        Some(list)
    }

    /// The counts of the day, as they stand in the first line.
    pub(super) fn counts(&self) -> Vec<(Outcome, String)> {
        self.outcomes.split.day(self.now).words()
    }

    /// Where the window's selection stands among these.
    fn place_in(window: &Window, list: &[Entry]) -> usize {
        let id = window.id.as_deref();
        let same = list.iter().position(|e| Some(e.id) == id);
        same.unwrap_or(window.at).min(list.len().saturating_sub(1))
    }

    fn listed(&self, window: &Window) -> (Vec<Entry<'_>>, usize) {
        let list = self.counted(window.what, window.span).unwrap_or_default();
        let on = Self::place_in(window, &list);
        (list, on)
    }

    fn step(&mut self, to: impl FnOnce(usize, usize) -> usize) {
        let Some(mut window) = self.view.window.take() else {
            return;
        };
        let (list, on) = self.listed(&window);
        let at = to(on, list.len()).min(list.len().saturating_sub(1));
        window.id = list.get(at).map(|e| e.id.to_owned());
        window.at = at;
        self.view.window = Some(window);
    }

    /// After a new reading: details of a run that left the list close, and
    /// the selection stays on its run.
    pub(super) fn keep_window(&mut self) {
        let Some(window) = &self.view.window else {
            return;
        };
        let list = self.counted(window.what, window.span).unwrap_or_default();
        let id = window.id.as_deref();
        let gone = !list.iter().any(|e| Some(e.id) == id);
        if gone && let Some(window) = &mut self.view.window {
            window.open = false;
        }
        self.step(|on, _| on);
    }

    fn open_window(&mut self, what: Outcome) {
        self.close_menu();
        if let Some(board) = &mut self.view.board {
            board.keep_theme();
        }
        self.view.confirm = None;
        self.view.window = Some(Window {
            what,
            span: Span::Today,
            id: None,
            at: 0,
            open: false,
            offset: 0,
        });
        self.step(|_, _| 0);
    }

    /// What a key does with the window; false: it is none of its keys.
    pub(super) fn window_key(&mut self, code: u8, act: Option<Act>) -> bool {
        if let Some(Act::Runs(what)) = act {
            match self.view.window.as_ref().is_some_and(|w| w.what == what) {
                true => self.view.window = None,
                false => self.open_window(what),
            }
            return true;
        }
        let page = self.window_page();
        let Some(window) = &mut self.view.window else {
            return false;
        };
        let span = Span::ALL.into_iter().find(|s| s.key().0 == code.into());
        match act {
            _ if span.is_some() => {
                (window.span, window.open) = (span.unwrap_or_default(), false);
                self.step(|_, _| 0);
            }
            Some(Act::Quit | Act::Help | Act::Longer | Act::Shorter) => return false,
            Some(Act::Back) if window.open => window.open = false,
            Some(Act::Back) => self.view.window = None,
            Some(Act::Details) => {
                (window.open, window.offset) = (!window.open && window.id.is_some(), 0);
            }
            Some(Act::Feedback) => {
                let Some(window) = &self.view.window else {
                    return true;
                };
                let (list, on) = self.listed(window);
                let ids: Vec<_> = list.iter().map(|e| e.id.to_owned()).collect();
                if !ids.is_empty() {
                    self.form_of(ids, on);
                }
            }
            Some(act) if window.open => {
                window.offset = keys::scrolled(Some(act), window.offset, usize::MAX, page);
                // As far as there are lines.
                self.settle();
            }
            Some(Act::Up | Act::LineUp) => self.step(|on, _| on.saturating_sub(1)),
            Some(Act::Down | Act::LineDown) => self.step(|on, _| on + 1),
            Some(Act::PageUp) => self.step(|on, _| on.saturating_sub(page)),
            Some(Act::PageDown) => self.step(|on, _| on + page),
            Some(Act::First) => self.step(|_, _| 0),
            Some(Act::Last) => self.step(|_, count| count),
            _ => {}
        }
        true
    }

    /// What a click in the window does; `None` is one beside it.
    pub(super) fn window_click(&mut self, hit: Option<Hit>, y: u16) {
        match hit {
            Some(Hit::Run(i)) => {
                self.step(|_, _| i);
                if let Some(window) = &mut self.view.window {
                    (window.open, window.offset) = (window.id.is_some(), 0);
                }
            }
            Some(Hit::Span(i)) => {
                if let Some(span) = Span::ALL.get(i) {
                    self.window_key(span.key().0 as u8, None);
                }
            }
            Some(Hit::Scroll(None, track, hidden)) => {
                self.window_slide(panels::first(track, hidden, y));
            }
            Some(_) => {}
            None => self.view.window = None,
        }
    }

    /// The scroll bar was taken to where this line, or this run, is the first.
    pub(super) fn window_slide(&mut self, first: usize) {
        let page = self.window_page();
        if let Some(window) = self.view.window.as_mut().filter(|w| w.open) {
            window.offset = first;
            return;
        }
        // The selected run is the last one that shows, but at the top.
        self.step(|_, _| match first {
            0 => 0,
            n => n + page - 1,
        });
    }

    /// The cells the window may take: under the first line, over the bar.
    /// Its menus are closed while the window is open.
    fn window_area(&self) -> Rect {
        let (w, h) = (usize::from(self.size.0), usize::from(self.size.1));
        if self.board().is_some() {
            return Rect::new(0, 1, w, h.saturating_sub(2));
        }
        let top = self.window_head().len();
        let rows = usize::from(self.rows());
        Rect::new(0, top, panes::width(self.size), rows.saturating_sub(top))
    }

    /// How many runs show at once, or a page of the details.
    fn window_page(&self) -> usize {
        let Some(window) = &self.view.window else {
            return 1;
        };
        let area = self.window_area();
        if window.open {
            return area.h.saturating_sub(6).max(1);
        }
        let (list, _) = self.listed(window);
        let heading = self.heading(window, &list);
        let (_, lines) = self.look_of(window.what, &list, area.w);
        let fit = panels::fit_runs(area, &heading, list.len(), lines);
        fit.shown.max(1)
    }

    /// Whether the runs of a list have names, and how many lines each has.
    fn look_of(&self, what: Outcome, list: &[Entry], width: usize) -> (bool, usize) {
        let names = |e: &Entry| match e.run {
            Some(i) => self.outcomes.names[i],
            None => names(e.id, &self.record(e.id)),
        };
        let named = list.iter().any(|e| names(e).0);
        // What there is to say of a landing has room beside a short number.
        let one = !named && what == Outcome::Landed && width >= WIDE;
        let one = one && list.iter().all(|e| names(e).1);
        (named, if one { 1 } else { 2 })
    }

    /// What the window says over its rows.
    fn heading(&self, window: &Window, list: &[Entry]) -> Vec<String> {
        let (what, span) = (window.what, window.span);
        if self.view.waiting {
            return vec!["Reading the ledger...".into()];
        }
        if let Some(why) = &self.unread {
            let why = why.trim_start_matches("the ledger cannot be read: ");
            let why = plain(why);
            return vec![format!(
                "The ledger can't be read, so nobody can say which runs {}: {why}",
                match what {
                    Outcome::Landed => "landed",
                    Outcome::Failed => "failed",
                    Outcome::Lost => "were lost",
                    Outcome::LeftOut => "are left out",
                }
            )];
        }
        if self.outcomes.split.of(what).is_none() {
            return vec![match what {
                Outcome::Landed => "There is no count yet, because no landing was ever reported \
                     here. aeon event change.merged reports one."
                    .into(),
                _ => "There is no count yet, because the ledger has no run.".to_owned(),
            }];
        }
        let day = self.now.format("%d %b %y").to_string().to_uppercase();
        let when = match span {
            Span::Today => format!("today, {day} UTC"),
            Span::Week => format!("in the seven days to {day} UTC"),
            Span::All => "in all".into(),
        };
        let nameless = list.iter().filter(|e| self.extra(what, e.id)).count();
        let count = list.len() - nameless;
        let mut lines = Vec::new();
        if count == 0 {
            let none = match what {
                Outcome::Landed => "No run landed",
                Outcome::Failed => "No run failed",
                Outcome::Lost => "No run was lost",
                Outcome::LeftOut => "No run is left out",
            };
            lines.push(format!("{none} {when}."));
        } else {
            let runs = list.iter().filter(|e| !self.extra(what, e.id));
            let agents = runs.map(|e| match e.run {
                Some(i) => self.outcomes.agents[i].as_str(),
                // Without a fact it is a record that is known.
                None => {
                    let r = self.strikes.feedback.runs.get(e.id);
                    r.and_then(|r| r["agent"].as_str()).unwrap_or_default()
                }
            });
            let agents = agents.map(|a| if a.trim().is_empty() { "no agent" } else { a });
            let agents = tally(agents, |name, n| format!("{n} {name}"));
            lines.push(format!("{count} {} {when}: {agents}", what.word()));
        }
        if matches!(what, Outcome::Failed | Outcome::Lost) && count > 0 {
            let reasons = list
                .iter()
                .filter_map(|e| Some(self.outcomes.reasons.get(&e.run?)?.0.as_str()));
            // Behind them, as some end with a figure of their own.
            let reasons = tally(reasons, |reason, n| format!("{reason} ({n})"));
            lines.push(format!("Reasons: {reasons}"));
        }
        match nameless {
            0 => {}
            1 => lines.push("The last one is no part of them: its record names no agent.".into()),
            n => lines.push(format!(
                "The last {n} are no part of them: their records name no agent."
            )),
        }
        // Where to find more, when there is nothing here.
        let more = [Span::Week, Span::All].into_iter();
        let more = more.skip_while(|s| *s != Span::All && span != Span::Today);
        let mut more = more.map(|s| (s, self.counted(what, s).map_or(0, |l| l.len())));
        if list.is_empty()
            && let Some((span, n)) = more.find(|(_, n)| *n > 0)
        {
            let (key, name) = span.key();
            lines.push(match span {
                Span::Week => format!("{key} shows {n} of the last {name}."),
                _ => format!("{key} shows all there are: {n}."),
            });
        }
        lines
    }

    /// Listed with the runs left out so that it can be decided, but not one.
    fn extra(&self, what: Outcome, id: &str) -> bool {
        what == Outcome::LeftOut && !self.strikes.has(id)
    }

    /// The record of a run, or what the tables have of it.
    fn record(&self, id: &str) -> Cow<'_, Value> {
        if let Some(r) = self.strikes.feedback.runs.get(id) {
            return Cow::Borrowed(r);
        }
        let fact = self.outcomes.fact(id).map(|i| &self.outcomes.facts.runs[i]);
        Cow::Owned(match fact {
            Some(f) => json!({"task": f.task, "agent": f.agent}),
            None => Value::Null,
        })
    }

    /// The landing of its task that came after this one ended badly.
    fn later(&self, what: Outcome, entry: &Entry) -> Option<String> {
        if !matches!(what, Outcome::Failed | Outcome::Lost) {
            return None;
        }
        let all = &self.outcomes;
        let f = &all.facts.runs[all.fact(entry.id)?];
        let task = number(f, self.strikes.feedback.runs.get(entry.id))?;
        let newest = all.landings.get(task)?;
        let time = newest.time.filter(|t| entry.time.is_some_and(|e| *t > e))?;
        let by = &all.agents[newest.run];
        let ago = words::ago(since(self.now, time));
        let number = all.facts.runs[newest.run].commit.as_deref();
        let number = number.map_or(String::new(), |c| format!(" as {}", commit(c)));
        Some(format!("landed later{number}, by {by}, {ago}"))
    }

    /// What there is to say of it in one line; None: nothing is recorded.
    fn summary(&self, what: Outcome, id: &str) -> Option<String> {
        let run = self.outcomes.fact(id);
        match what {
            Outcome::Landed => {
                let f = run.map(|i| &self.outcomes.facts.runs[i]);
                let number = f.and_then(|f| f.commit.as_deref()).map(commit);
                let lines = f.and_then(|f| f.added.zip(f.removed));
                let lines = lines.map(|(more, less)| format!("+{more} -{less} lines"));
                let known = [number, lines, ended::reviewed(&self.record(id))];
                let known: Vec<_> = known.into_iter().flatten().collect();
                (!known.is_empty()).then(|| known.join(" · "))
            }
            Outcome::Failed | Outcome::Lost => {
                let (_, line) = self.outcomes.reasons.get(&run?)?;
                (line != NO_REASON).then(|| line.clone())
            }
            Outcome::LeftOut => Some(match self.strikes.why(id) {
                Some(why) => format!("{} · decided by {}", plain(&why), self.strikes.who(id)),
                None => NO_AGENT.into(),
            }),
        }
    }

    fn when(&self, time: Time) -> String {
        let local = |t: Time| t.with_timezone(&(self.view.here.0)(t).fixed());
        let (then, now) = (local(time), local(self.now));
        match then.date_naive() == now.date_naive() {
            true => then.format("%H:%M").to_string(),
            false => then.format("%d %b %H:%M").to_string().to_uppercase(),
        }
    }

    fn ran(&self, what: Outcome, entry: &Entry, lines: usize) -> Ran {
        let r = self.record(entry.id);
        let text = |key: &str| r[key].as_str().map(str::trim).unwrap_or_default();
        let summary = self.summary(what, entry.id);
        let summary = summary.unwrap_or_else(|| panels::UNRECORDED.into());
        let (title, summary) = match lines {
            1 => (summary, String::new()),
            _ => (name(entry.id, &r), summary),
        };
        let agent = agent_name(text("agent"));
        let agent = match agent.is_empty() {
            true => "no agent".into(),
            false => format!("{} {agent}", icon(&self.provider_of(&agent))),
        };
        let fact = self.outcomes.fact(entry.id);
        let fact = fact.map(|i| &self.outcomes.facts.runs[i]);
        let seconds = fact.and_then(|f| f.seconds).or(r["duration_s"].as_f64());
        Ran {
            task: ended::named(entry.id, &r),
            title,
            agent,
            took: seconds.and_then(took).unwrap_or_else(|| "-".into()),
            when: entry.time.map_or("-".into(), |t| self.when(t)),
            ago: entry
                .time
                .map_or("-".into(), |t| words::ago(since(self.now, t))),
            summary,
            then: self.later(what, entry).unwrap_or_default(),
        }
    }

    /// All that is known of a run, as the panel of the events tells it.
    fn opened(&self, what: Outcome, entry: &Entry) -> Inspected {
        let id = entry.id;
        let r = self.record(id);
        let provider = self.provider_of(r["agent"].as_str().unwrap_or_default());
        let mut of = self.inspected_record(&provider, id);
        let note = entry.time.map(|t| words::ago(since(self.now, t)));
        let (word, ink) = match what {
            Outcome::Landed => ("✓ landed", Ink::CALM),
            Outcome::Failed => ("× failed", Ink::BAD),
            Outcome::Lost => ("○ lost", Ink::WARN),
            Outcome::LeftOut if self.strikes.has(id) => ("× left out", Ink::WARN),
            Outcome::LeftOut => ("! no agent", Ink::WARN),
        };
        of.state = Some((word.into(), ink, note.unwrap_or_default()));
        of.why = match what {
            Outcome::Landed => String::new(),
            _ => self.summary(what, id).unwrap_or(NO_REASON.into()),
        };
        let fact = self.outcomes.fact(id);
        let fact = fact.map(|i| &self.outcomes.facts.runs[i]);
        if what == Outcome::Landed {
            let whole = fact.and_then(|f| f.commit.as_deref()).map(plain);
            let whole = whole.unwrap_or_else(|| "not recorded".into());
            of.facts.insert(0, ("Commit", whole));
        }
        if let Some(later) = self.later(what, entry) {
            of.facts.insert(0, ("Since", later));
        }
        if of.name.is_empty() {
            of.name = label(id, 40);
        }
        of
    }

    /// The window as it is drawn in this place.
    pub(super) fn runs(&self) -> Option<Runs> {
        let window = self.view.window.as_ref()?;
        let area = self.window_area();
        let (list, on) = self.listed(window);
        let heading = self.heading(window, &list);
        let what = window.what;
        let (named, lines) = self.look_of(what, &list, area.w);
        let shown = panels::fit_runs(area, &heading, list.len(), lines).shown;
        let first = (on + 1).saturating_sub(shown.max(1));
        let entry = list.get(on).filter(|_| window.open);
        let rows = list.iter().skip(first).take(shown);
        Some(Runs {
            area,
            // The classic view has nothing around it.
            centred: self.board().is_some(),
            title: what.word(),
            letter: letter(what),
            heading,
            spans: Span::ALL.map(Span::key),
            span: Span::ALL.iter().position(|s| *s == window.span),
            stamp: match what {
                Outcome::Landed => "Landed",
                _ => "Ended",
            },
            named,
            lines,
            rows: rows.map(|e| self.ran(what, e, lines)).collect(),
            count: list.len(),
            first,
            on,
            of: entry.map(|e| {
                let mut of = self.opened(what, e);
                of.at = format!("{} of {}", on + 1, list.len());
                of
            }),
            offset: window.offset,
        })
    }

    /// What stands over the window in the classic view: a question or an
    /// answer, then the first line.
    fn window_head(&self) -> Vec<String> {
        let mut lines = super::above(self);
        lines.truncate(usize::from(self.rows()).saturating_sub(4).min(3));
        for line in &mut lines {
            *line = panes::cut(line, panes::width(self.size));
        }
        lines.push(super::head::head(self).text);
        lines
    }

    /// The classic view with the window; None: another thing shows there.
    pub(super) fn window_screen(&self) -> Option<Screen> {
        let v = &self.view;
        let over = v.form.is_some() || v.help.is_some() || v.page.is_some();
        if over || self.size.0 == 0 || self.size.1 == 0 {
            return None;
        }
        let mut rows = self.window_head();
        let top = rows.len();
        let window = self.runs()?;
        let height = usize::from(self.rows());
        let (lines, hits, offset) = panels::runs_alone(&window, height, v.unicode);
        rows.extend(lines.into_iter().skip(top));
        rows.resize(height, String::new());
        if self.has_menu() {
            rows.push(super::bar::menu(self).text);
        }
        if self.has_bar() {
            rows.push(super::bar::bar(self).text);
        }
        Some((rows, hits, offset))
    }

    /// The run that is selected in the window.
    #[cfg(test)]
    pub(super) fn window_run(&self) -> Option<&str> {
        self.view.window.as_ref()?.id.as_deref()
    }
}

#[cfg(test)]
#[path = "outcomes_tests.rs"]
pub(super) mod tests;
