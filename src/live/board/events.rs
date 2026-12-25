// SPDX-License-Identifier: BSD-3-Clause
//! What ended, as the panel of the events lists it.
use super::{
    super::{
        Snapshot, Time, ended,
        jobs::Pick,
        label,
        panels::{Event, Kind, Panel},
    },
    Board, EVENTS,
    data::brief,
    since,
};
use crate::ledger::own::Outcome;
use serde_json::Value;
use std::cmp::Reverse;

/// A record as the list of events has it.
pub(super) struct Happened {
    pub pick: Pick,
    pub at: Time,
    pub kind: Kind,
}

impl Snapshot {
    /// What ended, sorted as the panel is.
    pub(super) fn happened(&self, board: &Board) -> Vec<Happened> {
        let index = &self.strikes.feedback;
        let past = self.past();
        let wanted = |provider: &str| {
            let provider = provider.to_ascii_lowercase();
            provider.contains(&self.view.filter)
        };
        // None but the first of each provider can be among the first of all.
        let first = EVENTS + index.pending.len();
        let records = past.each().filter(|(provider, _)| wanted(provider));
        let records = records.flat_map(|(p, of)| of.ids.iter().take(first).map(move |id| (p, id)));
        let mut list: Vec<_> = records
            .filter_map(|(provider, id)| {
                Some(Happened {
                    at: index.ended(id)?,
                    kind: self.outcome(id, index.runs.get(id)?),
                    pick: Pick::Record(provider.clone(), id.clone()),
                })
            })
            .collect();
        let gone = board.gone.iter().filter(|g| wanted(&g.job.provider));
        list.extend(gone.map(|g| Happened {
            pick: Pick::Job(g.job.provider.clone(), g.job.id.clone()),
            at: g.at,
            kind: Kind::Ended,
        }));
        list.sort_by_key(|h| Reverse(h.at));
        list.truncate(EVENTS);
        let at = Panel::Events as usize;
        match board.sorts[at] {
            1 => list.sort_by_key(|h| h.kind),
            2 => list.sort_by(|a, b| a.pick.provider().cmp(b.pick.provider())),
            3 => list.sort_by_cached_key(|h| self.told(board, h).task),
            _ => {}
        }
        if board.reverse[at] {
            list.reverse();
        }
        list
    }

    /// How a run ended, by the rule of the counts in the first line.
    pub(super) fn outcome(&self, id: &str, r: &Value) -> Kind {
        if self.waits(id) {
            return Kind::Flagged;
        }
        let fact = self.outcomes.known(id, r);
        match fact.outcome(&self.strikes) {
            Some(Outcome::LeftOut) => Kind::Struck,
            Some(Outcome::Landed) => Kind::Finished,
            Some(Outcome::Failed) => Kind::Failed,
            Some(Outcome::Lost) => Kind::Lost,
            None => match (fact.decided.as_deref(), fact.how.as_deref()) {
                (Some("rejected" | "refused"), _) => Kind::Rejected,
                (None, Some("canceled" | "interrupted")) => Kind::Ended,
                (None, _) if matches!(r["cause"].as_str(), Some("stopped" | "interrupted")) => {
                    Kind::Ended
                }
                _ => Kind::Finished,
            },
        }
    }

    /// An event as its line has it.
    pub(super) fn told(&self, board: &Board, h: &Happened) -> Event {
        let ago = since(self.now, h.at);
        let agent = brief(h.pick.provider()).to_owned();
        let of = |kind| Event {
            ago,
            kind,
            ..Event::default()
        };
        match &h.pick {
            Pick::Record(_, id) => {
                let r = self.strikes.feedback.runs.get(id).unwrap_or(&Value::Null);
                let task = ended::named(id, r);
                let title = ended::called(id, r);
                let said = |key: &str| r[key].as_str();
                // It ended without an error, but not as it was meant to.
                let odd = r["landed"] != true && said("cause").is_some_and(|c| c != "ok");
                let why = match h.kind {
                    Kind::Struck => self.strikes.why(id).unwrap_or_default(),
                    Kind::Finished if !odd => String::new(),
                    Kind::Failed | Kind::Flagged | Kind::Finished => {
                        let line = said("cause_line").or(said("cause"));
                        line.unwrap_or_default().to_owned()
                    }
                    _ => String::new(),
                };
                Event {
                    title: match title.is_empty() {
                        true => agent.clone(),
                        false => format!("{title}, {agent}"),
                    },
                    task,
                    why: label(&why, 200),
                    ..of(h.kind)
                }
            }
            Pick::Job(p, id) => {
                let gone = board
                    .gone
                    .iter()
                    .find(|g| g.job.id == *id && g.job.provider == *p);
                let Some(gone) = gone else {
                    return of(h.kind);
                };
                let name = gone.job.name().unwrap_or_default();
                Event {
                    task: gone.job.kind().0,
                    title: format!("{name}{}{agent}", if name.is_empty() { "" } else { ", " }),
                    ..of(h.kind)
                }
            }
            _ => of(h.kind),
        }
    }
}
