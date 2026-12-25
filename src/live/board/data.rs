// SPDX-License-Identifier: BSD-3-Clause
//! What the panels show, from the readings.
use super::{
    super::{
        Snapshot, head,
        jobs::{self, Now, Pick},
        menu::{Entry, First},
        outcomes::letter,
        panels::{
            self, Count, Data, MenuItem, Meter, Mood, Panel, Provider, RowKind, Second, State,
        },
        runs::Run,
    },
    Board, listed,
};
use crate::{machine, words};
use std::time::Duration;

pub(super) fn mood(word: &str) -> Mood {
    match word {
        "running" | "busy" | "working" | "reviewing" | "active" => Mood::Works,
        "frozen" | "paused" | "stopped" | "input-required" | "auth-required" => Mood::Held,
        "stalled" | "failed" | "rejected" | "lost" => Mood::Bad,
        _ => Mood::Rests,
    }
}

/// `Claude (Anthropic)` as the panels call it.
pub(super) fn brief(provider: &str) -> &str {
    provider.split(" (").next().unwrap_or(provider)
}

/// Model and effort of `Agent·model·effort`, as far as they are known.
pub(super) fn model(who: &str) -> String {
    let parts = who.split('\u{b7}').skip(1);
    let known = parts.filter(|p| !p.contains("not reported"));
    let known: Vec<_> = known
        .map(|p| p.strip_prefix("claude-").unwrap_or(p))
        .collect();
    known.join(" ")
}

pub(super) fn tokens((read, wrote): (u64, u64)) -> String {
    format!("{} in, {} out", words::count(read), words::count(wrote))
}

impl Snapshot {
    /// The providers with their balances, sorted as the panel is.
    pub(super) fn balances(
        &self,
        board: &Board,
        now: &Now,
        rows: &[jobs::Row],
    ) -> Vec<(String, Provider)> {
        let names = rows.iter().filter_map(|r| match &r.pick {
            Pick::Provider(name) if name != jobs::OTHER => Some(name),
            _ => None,
        });
        let mut all: Vec<_> = names.map(|n| (n.clone(), self.balance(n))).collect();
        let part = |v: Option<f64>| v.unwrap_or(f64::INFINITY);
        let at = Panel::Providers as usize;
        match board.sorts[at] {
            1 => all.sort_by(|a, b| a.0.cmp(&b.0)),
            2 => all.sort_by(|a, b| part(a.1.left).total_cmp(&part(b.1.left))),
            3 => {
                let gap = |p: &Provider| part(p.left.zip(p.even).map(|(l, e)| l - e));
                all.sort_by(|a, b| gap(&a.1).total_cmp(&gap(&b.1)));
            }
            // The order of the table changes with the load, this one does not.
            _ => {
                let idle = |name: &str| !now.jobs.iter().any(|j| j.provider == name);
                all.sort_by_cached_key(|(name, _)| (idle(name), name.clone()));
            }
        }
        if board.reverse[at] {
            all.reverse();
        }
        all
    }

    pub(super) fn balance(&self, name: &str) -> Provider {
        let mut p = Provider {
            name: brief(name).to_owned(),
            ..Provider::default()
        };
        let Some(usage) = jobs::usage(self, name).filter(|u| u.unavailable_since.is_none()) else {
            return p;
        };
        p.left = usage.balance_pct.map(|n| (n / 100.).clamp(0., 1.));
        p.money = usage.balance_usd.map(|n| format!("${n:.2}"));
        if p.money.is_some() {
            p.left = usage.left_share;
            return p;
        }
        p.even = usage.even(self.now);
        p
    }

    pub(super) fn board_data(&self, board: &Board) -> Data {
        let v = &self.view;
        let now = Now::of(self);
        let mut rows = match v.waiting {
            true => Vec::new(),
            false => jobs::table(self, &now).1,
        };
        rows.retain(|r| listed(&r.pick));
        let selected = v.selected.as_ref();
        let on = |panel: Panel| selected.filter(|_| board.panel == panel);
        let row = match board.panel {
            Panel::Agents | Panel::Computer => rows.iter().position(|r| selected == Some(&r.pick)),
            _ => None,
        };
        let events = if v.waiting {
            Vec::new()
        } else {
            self.happened(board)
        };
        let balances = if v.waiting {
            Vec::new()
        } else {
            self.balances(board, &now, &rows)
        };
        let writers = if v.waiting {
            Vec::new()
        } else {
            self.writers(board)
        };
        let writer = on(Panel::Ledger).and_then(|p| writers.iter().position(|(w, _)| w == p));
        let event = on(Panel::Events).and_then(|p| events.iter().position(|h| h.pick == *p));
        let provider = on(Panel::Providers)
            .and_then(|p| balances.iter().position(|(name, _)| name == p.provider()));
        let over = self.over();
        // A question or an answer takes the place of the open menu, as in the
        // plain view; all else that is said leaves it there.
        let beside = v.said.is_none() && self.question().is_none();
        let mut said = Vec::new();
        said.extend(self.hold_line());
        // The search stands in the first line, as in the plain view: the
        // menu under it says what Enter and Esc do with it.
        let mut alert = self.alert();
        if v.editing || !v.filter.is_empty() {
            let end = if v.editing { "_" } else { " (F2 changes it)" };
            let rest = if alert.is_empty() { "" } else { " · " };
            // Of a long one the end shows, where the next letter goes.
            let hidden = match v.filter.len() {
                0..=24 => 0,
                n => n - 23,
            };
            let cut = if hidden > 0 { "…" } else { "" };
            let shown: String = v.filter.chars().skip(hidden).collect();
            alert = format!("Search /{cut}{shown}{end}{rest}{alert}");
        }
        said.extend(self.question());
        said.extend(v.said.clone());
        said.extend(v.doing.iter().map(|(_, line)| line.clone()));
        said.dedup();
        if said.is_empty() {
            let line = v.warning.iter().map(|w| w.replace(char::is_control, " "));
            said.extend(line.map(|line| format!("WARNING {line}")));
        }
        // Both menus are the ones of the plain view: `menu` says what is in
        // them, and here nothing is added, renamed or left out.
        let item = |e: Entry| MenuItem {
            key: e.key,
            word: e.word,
            usable: e.usable,
            chosen: e.chosen,
        };
        let mut tight = false;
        let (menu, aside, foot) = match self.first_line() {
            First::Entries(line) => {
                tight = !line.roomy;
                let aside = line.entries.iter().position(Entry::aside);
                let aside = aside.unwrap_or(line.entries.len());
                let menu: Vec<_> = line.entries.into_iter().map(item).collect();
                (menu, aside, String::new())
            }
            First::Says(foot) => (Vec::new(), 0, foot),
        };
        let second = self.second_line().map(|line| Second {
            title: line.title,
            tight: !line.roomy,
            items: line.entries.into_iter().map(item).collect(),
            subject: line.subject,
        });
        Data {
            clocks: head::clocks(self.now).into(),
            counts: self
                .counts()
                .into_iter()
                .map(|(what, text)| Count {
                    text,
                    letter: letter(what),
                })
                .collect(),
            alert,
            admin: self.admin(),
            computer: self.computer(board),
            providers: balances.into_iter().map(|(_, p)| p).collect(),
            provider,
            rows: self.board_rows(board, &now, &rows),
            row,
            none: match (v.waiting, v.filter.is_empty()) {
                (true, _) => "Reading...",
                (_, false) => "No matching agents",
                _ => "No agent runs.",
            },
            inspected: v.detail.as_ref().and_then(|more| {
                let at = match board.panel {
                    Panel::Events => event.map(|i| (i, events.len())),
                    _ => None,
                };
                let mut of = self.inspected(board, &now, selected?, more)?;
                of.at = at
                    .map(|(i, n)| format!("{} of {n}", i + 1))
                    .unwrap_or_default();
                Some(of)
            }),
            events: events.iter().map(|h| self.told(board, h)).collect(),
            event,
            writers: writers.into_iter().map(|(_, w)| w).collect(),
            writer,
            ledger: self.ledger_words(),
            sorts: Panel::ALL.map(|p| self.sort_name(board, p)),
            menu,
            aside,
            tight,
            foot,
            second,
            said,
            beside,
            offset: self.offset,
            window: over.map(|(_, window)| window),
            runs: self.runs(),
            shown: board.shown,
            sizes: board.sizes.clone(),
            panel: board.panel,
            theme: board.theme,
        }
    }

    /// What needs a look before all else.
    pub(super) fn alert(&self) -> String {
        let mut all = Vec::new();
        all.extend(self.paused_word());
        if let Some(line) = &self.chain {
            all.push(format!("WARNING {}", line.replace(char::is_control, " ")));
        }
        match self.strikes.feedback.pending.len() {
            0 => {}
            1 => all.push("1 flag to review".into()),
            n => all.push(format!("{n} flags to review")),
        }
        if self.agents.is_none() && !self.view.waiting {
            all.push("Process sample unavailable".into());
        }
        if let Some(late) = self.view.late {
            all.push(format!(
                "readings take {}ms",
                late.as_millis().div_ceil(100) * 100
            ));
        }
        all.join(" · ")
    }

    pub(super) fn computer(&self, board: &Board) -> panels::Computer {
        let verdict = &board.machine.report.computer;
        let grade = match (&verdict.grade, board.machine.recording) {
            (Some(g), _) => panels::Grade {
                letter: g.letter.clone(),
                reason: g.reason.clone(),
                short: Some(g.short),
            },
            (None, machine::Recording::Off) => panels::Grade {
                reason: "disk, network and grade are off: aeon machine on".into(),
                ..Default::default()
            },
            (None, _) if verdict.needed == 0 => panels::Grade {
                reason: "no grade yet".into(),
                ..Default::default()
            },
            (None, _) => panels::Grade {
                reason: format!(
                    "no grade yet: {} of {} stretches of ten minutes",
                    verdict.stretches, verdict.needed
                ),
                ..Default::default()
            },
        };
        let mut meters = board.meters.to_vec();
        let at = Panel::Computer as usize;
        if board.sorts[at] == 1 {
            let share = |m: &Meter| m.share.unwrap_or(-1.);
            meters.sort_by(|a, b| share(b).total_cmp(&share(a)));
        }
        if board.reverse[at] {
            meters.reverse();
        }
        panels::Computer {
            grade,
            meters,
            step: self.view.delay.time(),
        }
    }

    pub(super) fn board_rows(
        &self,
        board: &Board,
        now: &Now,
        rows: &[jobs::Row],
    ) -> Vec<panels::Row> {
        let jobs = &now.jobs;
        let mut all = Vec::new();
        for row in rows {
            let depth = match &row.pick {
                Pick::Provider(_) => 0,
                Pick::Job(_, id) => 1 + jobs.iter().find(|j| j.id == *id).map_or(0, |j| j.depth),
                Pick::Zombie(..) => 2,
                _ => 1,
            };
            let figures = |s: &Self| {
                let trees = now.trees(s, &row.pick);
                let frame = s.agents.as_ref()?;
                let trees = trees.iter().filter_map(|id| Some(&frame.trees.get(id)?.1));
                let (mut cpu, mut memory) = (None, None);
                for t in trees {
                    if let Some(share) = t.host_share {
                        *cpu.get_or_insert(0.) += share;
                    }
                    if let Some(n) = t.resident_bytes.value {
                        *memory.get_or_insert(0.) += n as f64;
                    }
                }
                Some((cpu, memory))
            };
            let text = || {
                let lines = row.lines.iter().map(|l| l.trim_start_matches([' ', '>']));
                lines.collect::<Vec<_>>().join(" ")
            };
            let mut new = panels::Row {
                depth,
                dim: row.dim,
                ..Default::default()
            };
            match &row.pick {
                Pick::Provider(name) => {
                    new.kind = RowKind::Provider;
                    new.name = brief(name).to_owned();
                    new.folded = row.children && self.view.folded.contains(name);
                    let n = jobs.iter().filter(|j| j.provider == *name).count();
                    new.more = match n {
                        0 => "idle".into(),
                        1 => "1 task".into(),
                        n => format!("{n} tasks"),
                    };
                    (new.processor, new.memory) = figures(self).unwrap_or_default();
                }
                Pick::Job(p, id) => {
                    let Some(job) = now.job(p, id) else { continue };
                    new.name = job.kind().0;
                    new.title = job.name().unwrap_or_default();
                    if job.started && !job.handed {
                        new.title = format!("started as {}", new.title);
                    }
                    new.agent = model(&job.who);
                    new.state = State {
                        word: job.state.clone(),
                        mood: mood(&job.state),
                    };
                    // The real time; a conversation in an app has none.
                    new.time = job.total().map(|s| Duration::from_secs(s.max(0) as u64));
                    new.more = self.more(job);
                    // Inside another process, its use is that one's.
                    if !job.inside() {
                        (new.processor, new.memory) = figures(self).unwrap_or_default();
                        let tree = now.trees(self, &row.pick);
                        let history = tree.first().and_then(|id| board.tasks.get(&id.pid));
                        new.history = history.cloned().unwrap_or_default();
                    }
                }
                Pick::App(provider) => {
                    new.kind = RowKind::Note;
                    let app = super::super::panes::app(self, provider);
                    new.title = app.map_or_else(text, |(name, sum)| {
                        format!("{name}, {}", super::super::procs::counted(sum.members))
                    });
                    (new.processor, new.memory) = figures(self).unwrap_or_default();
                }
                _ => {
                    new.kind = RowKind::Note;
                    new.title = text();
                }
            }
            all.push(new);
        }
        // Whether another one of its depth follows below the same row.
        for i in 0..all.len() {
            let depth = all[i].depth;
            let next = all[i + 1..].iter().find(|r| r.depth <= depth);
            all[i].last = next.is_none_or(|r| r.depth < depth);
        }
        all
    }

    /// What else is known of a job, in short.
    pub(super) fn more(&self, job: &Run) -> String {
        let mut parts = Vec::new();
        parts.extend(job.pace.clone());
        let change = job
            .worktree
            .as_ref()
            .and_then(|t| self.run_lines.get(t)?.as_ref());
        if let Some(c) = change.filter(|c| c.jobs <= 1 && c.added + c.removed > 0) {
            parts.push(format!("+{} -{} lines", c.added, c.removed));
        }
        if let Some(n) = job.tokens {
            parts.push(tokens(n));
        }
        if let Some(o) = &job.origin {
            parts.push(o.word.into());
        }
        if let (None, Some(quiet)) = (job.began, job.elapsed) {
            parts.push(format!("changed {} ago", words::short(quiet)));
        }
        parts.join(", ")
    }
}
