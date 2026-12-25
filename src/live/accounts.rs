// SPDX-License-Identifier: BSD-3-Clause
//! When each provider's account figures (balance, pace, reset) are read
//! again. Every provider has a countdown of its own; the reading itself is an
//! errand, so that neither keys nor another provider wait for it.
use super::{Snapshot, errand::Errand, feed, jobs, limits};
use crate::{
    Agent,
    agents::usage::age,
    discover::{self, Asked},
    sessions::Quota,
};
use std::{
    collections::BTreeMap,
    path::Path,
    time::{Duration, Instant},
};

const LEAST: u32 = 1;
const MOST: u32 = 90;
const USUAL: u32 = 30;
/// How soon F5 asks a provider's own tool again: providers limit how often
/// they may be asked.
const PAUSE: Duration = Duration::from_secs(15);
/// The widest a cell gets: `failed 89:59`, `by hand 100d`.
pub(super) const WIDTH: usize = 12;

/// Where Aeon can read a provider's figures by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Source {
    /// The usage command of this CLI, which asks the provider.
    Tool(&'static str),
    /// The session files of this agent.
    Files(&'static str),
}

impl Source {
    pub fn read(self, state: &Path) -> Answer {
        match self {
            Source::Tool(name) => match discover::ask(state, name) {
                Asked::Read => Answer::Read(Vec::new()),
                Asked::Failed => Answer::Failed,
                Asked::Absent => Answer::Absent,
            },
            Source::Files(agent) => match limits::files(agent) {
                None => Answer::Absent,
                Some(none) if none.is_empty() => Answer::Failed,
                Some(found) => Answer::Read(found),
            },
        }
    }
}

const SOURCES: [(Agent, Source); 3] = [
    (Agent::Codex, Source::Files("Codex")),
    (Agent::Grok, Source::Tool("grok")),
    (Agent::GeminiAg, Source::Tool("agy")),
];

/// What came of a reading.
#[derive(Debug)]
pub(super) enum Answer {
    /// The figures that no store holds yet.
    Read(Vec<Quota>),
    Failed,
    /// Nothing is there to ask.
    Absent,
}

#[derive(Default, PartialEq)]
enum State {
    /// To be asked now.
    #[default]
    Due,
    /// Asked, no answer yet.
    Open,
    Read,
    Failed,
    Absent,
}

#[derive(Default)]
struct Account {
    state: State,
    asked: Option<Instant>,
    answered: Option<Instant>,
}

/// Off (the default) it asks nothing and shows nothing: a print, or a
/// snapshot that is replayed.
#[derive(Default)]
pub(super) struct Accounts {
    now: Option<Instant>,
    /// The minutes the user chose, by provider.
    pub minutes: BTreeMap<String, u32>,
    all: BTreeMap<String, Account>,
}

/// What the user calls the account that the tools of this provider use.
pub(super) fn nickname(provider: &str) -> Option<&'static str> {
    crate::settings::here().account(feed::provider(provider))
}

/// Those of `minutes` that are valid.
pub(super) fn valid(minutes: u64) -> Option<u32> {
    let minutes = u32::try_from(minutes).ok()?;
    (LEAST..=MOST).contains(&minutes).then_some(minutes)
}

fn sources() -> impl Iterator<Item = (&'static str, Source)> {
    let titled = |(agent, source)| Some((feed::process_title(agent)?, source));
    SOURCES.into_iter().filter_map(titled)
}

fn every(minutes: u32) -> String {
    match minutes {
        1 => "every minute".into(),
        n => format!("every {n} minutes"),
    }
}

impl Accounts {
    pub fn new(now: Instant, minutes: BTreeMap<String, u32>) -> Self {
        Self {
            now: Some(now),
            minutes,
            all: sources()
                .map(|(title, _)| (title.to_owned(), Account::default()))
                .collect(),
        }
    }

    pub fn on(&self) -> bool {
        self.now.is_some()
    }

    fn interval(&self, provider: &str) -> Duration {
        let minutes = self.minutes.get(provider).copied().unwrap_or(USUAL);
        Duration::from_secs(60 * u64::from(minutes))
    }

    /// Until the next reading.
    fn left(&self, provider: &str, account: &Account, now: Instant) -> Duration {
        let next = account.answered.map(|t| t + self.interval(provider));
        next.map_or(Duration::ZERO, |t| t.saturating_duration_since(now))
    }

    /// Whole seconds until then, as they show: the last one is `0:01`.
    fn seconds(&self, provider: &str, account: &Account, now: Instant) -> u64 {
        self.left(provider, account, now).as_millis().div_ceil(1000) as u64
    }

    /// The time goes on. Whether a countdown shows another second.
    pub fn tick(&mut self, now: Instant) -> bool {
        let Some(before) = self.now else {
            return false;
        };
        self.now = Some(now);
        let counts = |a: &Account| matches!(a.state, State::Read | State::Failed);
        let mut all = self.all.iter().filter(|(_, a)| counts(a));
        all.any(|(p, a)| self.seconds(p, a, before) != self.seconds(p, a, now))
    }

    /// The readings to begin now, one per provider at a time.
    pub fn due(&mut self, now: Instant, state: &Path) -> Vec<Errand> {
        let mut due = Vec::new();
        for (title, source) in sources() {
            let Some(account) = self.all.get(title) else {
                continue;
            };
            let ready = match account.state {
                State::Due => true,
                State::Open => false,
                _ => self.left(title, account, now).is_zero(),
            };
            if ready {
                let account = Account {
                    state: State::Open,
                    asked: Some(now),
                    answered: None,
                };
                self.all.insert(title.into(), account);
                due.push(Errand::Ask(title, source, state.to_owned()));
            }
        }
        due
    }

    /// The countdown starts with the answer.
    pub fn answered(&mut self, provider: &str, state: &Answer, now: Instant) {
        if let Some(account) = self.all.get_mut(provider) {
            account.answered = Some(now);
            account.state = match state {
                Answer::Read(_) => State::Read,
                Answer::Failed => State::Failed,
                Answer::Absent => State::Absent,
            };
        }
    }

    /// Read all of them now; what is said about it.
    pub fn reload(&mut self) -> Option<String> {
        let now = self.now?;
        let mut early = Vec::new();
        for (title, source) in sources() {
            let Some(account) = self.all.get_mut(title) else {
                continue;
            };
            let soon = |t: Instant| now.saturating_duration_since(t) < PAUSE;
            let tool = matches!(source, Source::Tool(_));
            if account.state == State::Open {
                continue;
            }
            if tool && account.state != State::Absent && account.asked.is_some_and(soon) {
                early.push(title);
                continue;
            }
            account.state = State::Due;
        }
        Some(match early.is_empty() {
            true => "Reading the account figures of all providers".into(),
            false => format!(
                "Asked less than {} s ago, not again: {}",
                PAUSE.as_secs(),
                early.join(", ")
            ),
        })
    }

    /// Lengthen or shorten the time between two readings of this provider by
    /// a minute; what is said about it.
    pub fn step(&mut self, provider: &str, longer: bool) -> Option<String> {
        self.now?;
        let known = self.all.get(provider);
        if known.is_none_or(|a| a.state == State::Absent) {
            return Some(format!(
                "{provider}: Aeon can't read its account by itself, only what is recorded by hand"
            ));
        }
        let minutes = self.minutes.get(provider).copied().unwrap_or(USUAL);
        let minutes = match longer {
            true => (minutes + 1).min(MOST),
            false => (minutes - 1).max(LEAST),
        };
        self.minutes.insert(provider.into(), minutes);
        Some(format!("{provider}: account read {}", every(minutes)))
    }

    /// The time left, or why there is none; None where Aeon can't ask.
    fn cell(&self, provider: &str) -> Option<String> {
        let (now, account) = (self.now?, self.all.get(provider)?);
        let left = || {
            let s = self.seconds(provider, account, now);
            format!("{}:{:02}", s / 60, s % 60)
        };
        Some(match account.state {
            State::Due | State::Open => "reading".into(),
            State::Read => left(),
            State::Failed => format!("failed {}", left()),
            State::Absent => return None,
        })
    }
}

/// How a figure comes that Aeon doesn't ask for: typed in, or sent along by
/// the agent when it works.
const HAND: &str = "by hand";
const SENT: &str = "sent";

fn comes(s: &Snapshot, provider: &str) -> &'static str {
    let sent = jobs::usage(s, provider).is_some_and(|u| u.automatic);
    if sent { SENT } else { HAND }
}

/// What stands in a provider's REFRESH cell.
pub(super) fn cell(s: &Snapshot, provider: &str) -> String {
    if provider == jobs::OTHER {
        return "-".into();
    }
    s.view.accounts.cell(provider).unwrap_or_else(|| {
        let how = comes(s, provider);
        match jobs::usage(s, provider).and_then(|u| u.read_at) {
            Some(at) => format!("{how} {}", age(s.now - at)),
            None => how.into(),
        }
    })
}

/// Whether that cell says how old the figure is.
pub(super) fn aged(cell: &str) -> bool {
    [HAND, SENT].iter().any(|how| {
        let rest = cell.strip_prefix(how);
        rest.is_some_and(|age| age.starts_with(' '))
    })
}

/// Lengthen or shorten the time between two readings of this provider; what
/// is said about it.
pub(super) fn step(s: &mut Snapshot, provider: &str, longer: bool) -> Option<String> {
    let sent = comes(s, provider) == SENT;
    let said = s.view.accounts.step(provider, longer)?;
    let asked = s.view.accounts.cell(provider).is_some();
    Some(match sent && !asked {
        true => format!("{provider}: its figures come by themselves when it works, not by a clock"),
        false => said,
    })
}

#[cfg(test)]
#[path = "accounts_tests.rs"]
mod tests;
