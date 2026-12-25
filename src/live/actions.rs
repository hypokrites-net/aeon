// SPDX-License-Identifier: BSD-3-Clause
//! The second lines. Actions, on F3, holds what can be done to the selected
//! row; View, on F4, how the table is shown. One is open at a time, over the
//! key bar. F6 to F9 do their item at once while a line is open, and only
//! open Actions on that item while none is.
use super::{
    Snapshot,
    jobs::{self, Pick},
    keys::{self, Act, Sort},
    procs, zombies,
};
use crate::run::{
    acts::{self, Deed, Level, Standing, Target},
    condition::{Kind, Living},
    slow,
};

const ITEMS: [Act; 6] = [
    Act::Freeze,
    Act::Hibernate,
    Act::Halt,
    Act::Strike,
    Act::Priority,
    Act::Slow,
];

const VIEW: [Act; 4] = [Act::SortCpu, Act::Collapse, Act::Expand, Act::Settings];

/// The open second line.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Menu {
    /// View, not Actions.
    view: bool,
    /// The highlighted item.
    at: usize,
    /// The highlighted priority, while one is chosen in place of the items.
    level: Option<Level>,
    /// The row it was opened on, and how far the list was scrolled then.
    from: Option<Pick>,
    offset: usize,
}

impl Menu {
    pub fn chosen(&self) -> Act {
        self.items()[self.at]
    }

    fn items(&self) -> &'static [Act] {
        if self.view { &VIEW } else { &ITEMS }
    }
}

impl Snapshot {
    /// The items and what each is called on this row.
    pub(super) fn actions(&self) -> Vec<(Act, String)> {
        let items = self.view.menu.as_ref().map_or(&[][..], Menu::items);
        let named = |&act: &Act| {
            let word = match act {
                Act::Freeze if self.standing().frozen => "Resume".into(),
                Act::Freeze => "Freeze".into(),
                Act::Hibernate => "Hibernate".into(),
                Act::Halt => "Halt".into(),
                Act::Strike => self.feedback_label().unwrap_or_else(|| "Strike".into()),
                Act::Priority => "Priority".into(),
                Act::SortCpu if self.view.sort == Sort::Cpu => "Sort by CPU: on".into(),
                Act::SortCpu => "Sort by CPU: off".into(),
                Act::Collapse => "Collapse".into(),
                Act::Expand => "Expand tree".into(),
                Act::Settings => "Settings".into(),
                _ if self.standing().slow => "Full speed".into(),
                _ => "Slow".into(),
            };
            (act, word)
        };
        items.iter().map(named).collect()
    }

    /// The Actions line is open.
    pub(super) fn acting(&self) -> bool {
        self.view.menu.as_ref().is_some_and(|m| !m.view)
    }

    /// The row the Actions line is for: its task and agent. View names none.
    pub(super) fn subject(&self) -> String {
        if self.view.menu.as_ref().is_some_and(|m| m.view) {
            return String::new();
        }
        let Some(pick) = &self.view.selected else {
            return String::new();
        };
        match pick {
            Pick::Job(_, id) => {
                let jobs = jobs::all(self);
                let Some(job) = jobs.iter().find(|j| j.id == *id) else {
                    return id.clone();
                };
                let agent = job.who.split('\u{b7}').next().unwrap_or_default();
                let task = job.task.as_deref().map(|t| super::label(t, 64));
                let task = task.or_else(|| job.quoted());
                format!("{} by {agent}", task.unwrap_or_else(|| format!("#{id}")))
            }
            Pick::Zombie(..) => {
                let named = |z| format!("{} by {}", zombies::name(z), super::label(&z.agent, 32));
                self.zombie(pick).map(named).unwrap_or_default()
            }
            Pick::Record(p, id) => {
                let agent = p.split(" (").next().unwrap_or(p);
                let name = self.ended_name(id, &self.ended_rows(self.past().of(p)));
                format!("{name} by {agent}")
            }
            Pick::Model(_, model, _) => super::label(model, 64),
            Pick::Host(id) | Pick::Writer(id, _) => super::label(id, 64),
            Pick::App(p) => format!("the app of {p}"),
            Pick::Provider(p) | Pick::Zombies(p) => p.clone(),
        }
    }

    /// Why an item can't be used on this row, in one line.
    pub(super) fn usable(&self, act: Act) -> Result<(), String> {
        match act {
            Act::Strike if self.feedback_label().is_none() => {
                Err("Nothing recorded to strike here: choose a run or its agent".into())
            }
            Act::Collapse => {
                let rows = jobs::rows(self);
                match keys::all_folded(self, &rows) {
                    true => Err("Every provider is collapsed".into()),
                    false => Ok(()),
                }
            }
            Act::Freeze | Act::Hibernate | Act::Halt | Act::Priority | Act::Slow => {
                self.target(act).map(|_| ())
            }
            _ => Ok(()),
        }
    }

    /// What this item acts on: the run, or the process tree of a task that
    /// Aeon did not start. Else why there is none.
    fn target(&self, act: Act) -> Result<Target, String> {
        let no = |why: &str| Err(why.to_owned());
        match &self.view.selected {
            // Its number may be another process's by now.
            Some(_) if self.on_events() => no("This has ended"),
            Some(Pick::Host(_) | Pick::Writer(..)) => no("The ledger only says who wrote to it"),
            Some(Pick::Job(_, id)) if id.contains('/') => {
                no("It shares the process of its session or app: not possible for it alone")
            }
            Some(Pick::Job(_, id)) => {
                let Ok(pid) = id.parse() else {
                    return no("Its process is not known");
                };
                match self.carrier(pid) {
                    Some((run, true)) => {
                        return Ok(Target::Run(run.run.clone(), run.dir.clone()));
                    }
                    Some((run, false)) => {
                        let task = super::label(&run.task, 32);
                        return Err(format!(
                            "It runs inside {task} by {}: choose that",
                            run.agent
                        ));
                    }
                    None => {}
                }
                let trees = self.agents.iter().flat_map(|f| f.trees.values());
                let mut members = trees.flat_map(|(_, tree)| &tree.processes);
                match members.find(|m| m.id.pid == pid) {
                    Some(m) if procs::desktop(m) => no("This is the app itself, not a task"),
                    Some(_) if act == Act::Hibernate => no(acts::NOT_OURS),
                    Some(m) => Ok(Target::Tree(pid, m.id.start)),
                    None => no("Its process can't be seen now"),
                }
            }
            Some(Pick::Zombie(..)) => {
                let kind = self.view.selected.as_ref().and_then(|p| self.zombie(p));
                let stalled = kind.is_some_and(|z| z.kind == Kind::Stalled);
                match self.stoppable() {
                    None => no("Nothing of this run is running that Aeon may end"),
                    Some(_) if act != Act::Halt && !stalled => {
                        no("What is left of a run can only be halted")
                    }
                    Some((run, dir)) => Ok(Target::Run(run, dir)),
                }
            }
            Some(Pick::Record(..)) => no("This run has ended"),
            _ => no("Choose a task first: this row is none"),
        }
    }

    /// The task of this name on this screen, for a command.
    pub(super) fn find(&mut self, deed: Deed, name: &str) -> Option<super::look::Found> {
        let jobs = jobs::all(self);
        let mut mine = jobs.iter().filter(|j| j.task.as_deref() == Some(name));
        let job = mine.next()?;
        let others = mine.count();
        if others > 0 {
            return Some(Err(format!("{name} is the task of {} agents", others + 1)));
        }
        self.view.selected = Some(Pick::Job(job.provider.clone(), job.id.clone()));
        let act = match deed {
            Deed::Halt => Act::Halt,
            _ => Act::Freeze,
        };
        Some(self.target(act).map(|target| (target, self.subject())))
    }

    /// The run of `aeon run` that carries this process, and whether the job
    /// is that run: an agent below another job of it is not.
    fn carrier(&self, pid: u32) -> Option<(&Living, bool)> {
        let run = self
            .living
            .iter()
            // A row of a run whose command is no known agent is its `aeon run`.
            .find(|r| r.wrapper == pid || r.members.iter().any(|p| p.pid == pid))?;
        let above = run.above(pid);
        let jobs = jobs::all(self);
        let mut others = jobs.iter().filter(|j| !j.inside()).filter_map(|j| j.pid());
        Some((run, !others.any(|p| above.contains(&p))))
    }

    /// How the OS runs the selected job.
    fn standing(&self) -> Standing {
        let pid = match &self.view.selected {
            Some(Pick::Job(_, id)) => id.parse().ok(),
            _ => None,
        };
        let found = pid.and_then(|pid: u32| self.standing.get(&pid));
        found.copied().unwrap_or_default()
    }

    /// The priorities to choose from, once Priority was chosen: each one's
    /// word, the present one marked, and which is highlighted.
    pub(super) fn levels(&self) -> Option<(Vec<(Act, String)>, Act)> {
        let at = self.view.menu.as_ref()?.level?;
        let now = self.standing().level;
        let word = |l: Level| match l == now {
            true => (Act::Level(l), format!("{} (now)", l.name())),
            false => (Act::Level(l), l.name().to_owned()),
        };
        let words = Level::ALL.into_iter().map(word).collect();
        Some((words, Act::Level(at)))
    }

    /// Have this done; what came of it is said when it is.
    pub(super) fn order(&mut self, deed: Deed, target: Target) {
        let name = self.subject();
        self.view.said = Some(doing(deed, &name));
        self.view.deed = Some((deed, target, name));
    }

    /// Open the line this item is on, in place of the other one.
    fn open_menu(&mut self, act: Act) {
        let view = VIEW.contains(&act);
        if self.view.selected.is_none() && !view {
            return;
        }
        // The list has given up its line already when one was open.
        let was = self.view.menu.take();
        let (from, offset) = match was {
            Some(menu) => (menu.from, menu.offset),
            None => (self.view.selected.clone(), self.offset),
        };
        let mut menu = Menu {
            view,
            at: 0,
            level: None,
            from,
            offset,
        };
        menu.at = menu.items().iter().position(|a| *a == act).unwrap_or(0);
        self.view.menu = Some(menu);
    }

    /// The list gets its line back, as it stood.
    pub(super) fn close_menu(&mut self) {
        if let Some(menu) = self.view.menu.take()
            && menu.from == self.view.selected
        {
            self.offset = menu.offset;
        }
    }

    /// Whether the key was one of the second line.
    pub(super) fn menu_key(&mut self, code: u8, act: Option<Act>) -> bool {
        let view = self.view.menu.as_ref().map(|m| m.view);
        let opens = match act {
            Some(Act::Actions) => true,
            Some(Act::Freeze | Act::Halt | Act::Strike | Act::Priority) => view.is_none(),
            _ => false,
        };
        if opens && !self.view.actions {
            self.view.said = Some(acts::OFF.into());
            return true;
        }
        let act = match (act, view) {
            (_, Some(_)) if code == keys::F10 => Some(Act::Slow),
            (Some(Act::Freeze), Some(true)) => Some(Act::SortCpu),
            (Some(Act::Halt), Some(true)) => Some(Act::Collapse),
            (Some(Act::Strike), Some(true)) => Some(Act::Expand),
            (Some(Act::Priority), Some(true)) => Some(Act::Settings),
            (act, _) => act,
        };
        match (act, view) {
            (Some(Act::Actions), None | Some(true)) => {
                self.open_menu(Act::Freeze);
                return true;
            }
            // The details show no table to change.
            (Some(Act::View), None | Some(false)) if self.view.detail.is_none() => {
                self.open_menu(Act::SortCpu);
                return true;
            }
            _ => {}
        }
        let Some(menu) = &mut self.view.menu else {
            let opens = matches!(
                act,
                Some(Act::Freeze | Act::Halt | Act::Strike | Act::Priority)
            );
            if let Some(act) = act.filter(|_| opens) {
                self.open_menu(act);
            }
            return opens;
        };
        if let Some(level) = menu.level {
            let all = Level::ALL;
            let at = all.iter().position(|l| *l == level).unwrap_or(0);
            match act {
                Some(Act::Left) => menu.level = Some(all[(at + all.len() - 1) % all.len()]),
                Some(Act::Right) => menu.level = Some(all[(at + 1) % all.len()]),
                Some(Act::Details) => self.set_level(level),
                Some(Act::Back | Act::Priority) => menu.level = None,
                _ => {
                    // The choice was for the row it was opened on.
                    menu.level = None;
                    return self.menu_key(code, act);
                }
            }
            return true;
        }
        let items = menu.items();
        let last = items.len() - 1;
        match act {
            Some(Act::Left) => menu.at = menu.at.checked_sub(1).unwrap_or(last),
            Some(Act::Right) => menu.at = if menu.at == last { 0 } else { menu.at + 1 },
            Some(Act::Details) => {
                let chosen = menu.chosen();
                self.run_item(chosen);
            }
            Some(Act::Actions | Act::View | Act::Back) => self.close_menu(),
            Some(act) => {
                let Some(at) = items.iter().position(|a| *a == act) else {
                    return false;
                };
                menu.at = at;
                self.run_item(act);
            }
            None => return false,
        }
        true
    }

    pub(super) fn set_level(&mut self, level: Level) {
        if let Some(menu) = &mut self.view.menu {
            menu.level = None;
        }
        match self.target(Act::Priority) {
            Ok(target) => self.order(Deed::Priority(level), target),
            Err(why) => self.view.said = Some(why),
        }
    }

    /// Fold every provider, or open every level.
    fn fold_every(&mut self, fold: bool) {
        self.view.folded.clear();
        self.view.unfolded.clear();
        let rows = jobs::rows(self);
        let all = rows.iter().filter(|r| r.level == 0 && r.children);
        let all: Vec<_> = all.map(|r| r.pick.provider().to_owned()).collect();
        match fold {
            true => self.view.folded.extend(all),
            false => self.view.unfolded.extend(all),
        }
        self.view.follow = true;
        self.reconcile();
    }

    pub(super) fn run_item(&mut self, act: Act) {
        if let Err(why) = self.usable(act) {
            self.view.said = Some(why);
            return;
        }
        if let (true, Some(menu)) = (VIEW.contains(&act), &mut self.view.menu) {
            // The rows move: where the list stood before is no help.
            menu.from = None;
        }
        match act {
            Act::SortCpu => {
                self.view.sort = match self.view.sort {
                    Sort::Cpu => Sort::Task,
                    _ => Sort::Cpu,
                };
                self.view.follow = true;
                return;
            }
            Act::Collapse | Act::Expand => {
                self.fold_every(act == Act::Collapse);
                return;
            }
            Act::Settings => return self.open_settings(),
            _ => {}
        }
        match (act, self.target(act)) {
            (Act::Freeze, Ok(target)) => {
                let deed = match self.standing().frozen {
                    true => Deed::Resume,
                    false => Deed::Freeze,
                };
                self.order(deed, target);
            }
            (Act::Halt, Ok(target)) => self.view.confirm = Some((Deed::Halt, target)),
            // It ends processes: the question says first what comes free.
            (Act::Hibernate, Ok(target)) => self.view.confirm = Some((Deed::Hibernate, target)),
            (Act::Slow, Ok(target)) => match self.standing() {
                is if is.slow => self.order(Deed::FullSpeed, target),
                // What can't be undone is asked for first.
                is if is.one_way => {
                    self.view.confirm = Some((Deed::Slow(slow::PERCENT), target));
                }
                _ => self.order(Deed::Slow(slow::PERCENT), target),
            },
            (Act::Priority, _) => {
                let level = self.standing().level;
                if let Some(menu) = &mut self.view.menu {
                    menu.level = Some(level);
                }
            }
            (Act::Strike, _) => {
                self.close_menu();
                self.open_form();
            }
            _ => self.close_menu(),
        }
    }
}

/// The line while it is under way.
pub(super) fn doing(deed: Deed, name: &str) -> String {
    let doing = match deed {
        Deed::Freeze => "Freezing",
        Deed::Resume => "Resuming",
        Deed::Hibernate => "Hibernating",
        Deed::Halt => "Halting",
        Deed::Priority(_) => "Setting the priority of",
        Deed::Slow(_) => "Slowing",
        Deed::FullSpeed => "Full speed for",
    };
    format!("{doing} {name}")
}

#[cfg(test)]
#[path = "actions_tests.rs"]
mod tests;
