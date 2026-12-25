// SPDX-License-Identifier: BSD-3-Clause
//! What a key asks for that takes the disk or another process: each is done
//! on a thread of its own, and its outcome changes the rows it is about at
//! once, without waiting for the next look.
use super::{
    Snapshot,
    accounts::{Answer, Source},
    actions,
    choices::Choices,
    detail, feedback, windows,
};
use crate::{
    Agent,
    run::acts::{self, Deed, Level, Standing, Target},
    settings,
    strike::Strikes,
};
use serde_json::Value;
use std::{io, path::PathBuf, sync::Arc, time::Instant};

/// How many lines the details show of each output of a run.
const LINES: usize = 10;

pub(super) enum Errand {
    Pause(crate::run::pause::Command),
    Build(crate::run::pause::Offer),
    /// Do this to a run or a task of this name. A halt takes up to half a
    /// minute, and nothing else waits for it.
    Act(Deed, Target, String),
    /// A decision about `id`: a run, or several as they are said.
    Feedback {
        root: PathBuf,
        action: &'static str,
        args: Value,
        id: String,
    },
    /// The end of this agent's action logs, for its details.
    Actions(Agent, PathBuf),
    /// What the run that logs in this folder printed last.
    Printed(PathBuf),
    /// The last message and steps in this session's log.
    Words(PathBuf),
    /// Read the account figures of this provider.
    Ask(&'static str, Source, PathBuf),
    /// Keep what was chosen in the state folder.
    Keep(PathBuf, Choices),
    /// Read the settings, after this change of one if there is any: None is
    /// the usual value.
    Settings(Option<(&'static str, Option<String>)>),
}

/// What came of an errand.
pub(super) enum Done {
    Paused(io::Result<crate::run::pause::Report>),
    Build(io::Result<String>),
    Acted(Deed, Target, acts::Answer),
    Feedback(String, io::Result<(Value, Arc<Strikes>)>),
    Actions(Agent, Vec<String>),
    Printed(PathBuf, [Vec<String>; 2]),
    Words(PathBuf, Option<crate::sessions::words::Words>),
    Asked(&'static str, Answer),
    Kept(io::Result<()>),
    Settings(
        Option<(&'static str, Result<Vec<String>, String>)>,
        windows::Held,
    ),
}

impl Errand {
    pub fn run(self) -> Done {
        match self {
            Errand::Pause(cmd) => Done::Paused(cmd.run(&crate::store::default_root())),
            Errand::Build(offer) => Done::Build(offer.accept(&crate::store::default_root())),
            Errand::Act(deed, target, name) => {
                let answer = acts::act(deed, &target, &name, &mut acts::Os::default());
                Done::Acted(deed, target, answer)
            }
            Errand::Feedback {
                root,
                action,
                args,
                id,
            } => Done::Feedback(id, feedback::save(&root, action, args)),
            Errand::Actions(agent, logs) => Done::Actions(agent, detail::actions(agent, &logs)),
            Errand::Printed(dir) => {
                let lines = crate::run::output::last(&dir, LINES);
                Done::Printed(dir, lines)
            }
            Errand::Words(log) => {
                let words = crate::sessions::words::read(&log).ok();
                Done::Words(log, words)
            }
            Errand::Ask(provider, source, state) => Done::Asked(provider, source.read(&state)),
            Errand::Keep(state, choices) => Done::Kept(choices.keep(&state)),
            Errand::Settings(change) => {
                let change =
                    change.map(|(name, value)| (name, settings::alter(name, value.as_deref())));
                Done::Settings(change, windows::Held::read())
            }
        }
    }
}

impl Snapshot {
    /// What the keys so far asked for.
    pub(super) fn errands(&mut self) -> Vec<Errand> {
        let mut all = std::mem::take(&mut self.view.wants);
        if let Some((deed, target, name)) = self.view.deed.take() {
            // One at a time for one task.
            if self.view.doing.iter().any(|(t, _)| *t == target) {
                self.view.said = Some("Still busy with that one".into());
            } else {
                let line = actions::doing(deed, &name);
                self.view.doing.push((target.clone(), line));
                all.push(Errand::Act(deed, target, name));
            }
        }
        all
    }

    /// Show what came of an errand. Whether it changed what a look reads: one
    /// under way may have read it before.
    pub(super) fn done(&mut self, done: Done, now: Instant) -> bool {
        match done {
            Done::Paused(result) => {
                self.paused(result);
                true
            }
            Done::Build(result) => {
                self.view.said = Some(result.unwrap_or_else(|e| e.to_string()));
                true
            }
            Done::Acted(deed, target, answer) => {
                self.view.doing.retain(|(t, _)| *t != target);
                if answer.is_ok() {
                    self.acted(deed, &target);
                }
                let said = self.halted_for_end(&target, answer.is_ok());
                let answer = answer.unwrap_or_else(|why| why);
                self.view.said = Some(said.unwrap_or(answer));
                true
            }
            Done::Feedback(id, result) => {
                self.saved(&id, result);
                true
            }
            Done::Actions(agent, lines) => {
                self.view.reading.retain(|a| *a != agent);
                self.view.tail = Some((agent, lines));
                self.refresh_detail();
                false
            }
            Done::Printed(dir, lines) => {
                self.view.printing = None;
                self.view.printed = Some((dir, lines));
                self.refresh_detail();
                false
            }
            Done::Settings(change, held) => {
                self.set(change, held);
                false
            }
            Done::Words(log, words) => {
                if let Some(board) = &mut self.view.board {
                    board.heard(log, words);
                }
                false
            }
            Done::Asked(provider, answer) => {
                self.view.accounts.answered(provider, &answer, now);
                match answer {
                    Answer::Read(found) => {
                        self.view.found.extend(found);
                        true
                    }
                    // Its note says that the last one stands.
                    Answer::Failed => true,
                    Answer::Absent => false,
                }
            }
            Done::Kept(result) => {
                if let Err(e) = result {
                    let why = format!("Not saved, the next start of the view has the old one: {e}");
                    self.view.said = Some(why);
                }
                false
            }
        }
    }

    /// Its row says it before a look has read it.
    fn acted(&mut self, deed: Deed, target: &Target) {
        if deed == Deed::Halt {
            self.view.stopped.push(target.clone());
        }
        let pids: Vec<u32> = match target {
            Target::Tree(pid, _) => vec![*pid],
            Target::Run(run, _) => {
                let mut runs = self.living.iter();
                let run = runs.find(|r| r.run == *run);
                let members = run.into_iter().flat_map(|r| &r.members);
                members.map(|p| p.pid).collect()
            }
        };
        for pid in pids {
            let is = self.standing.entry(pid).or_default();
            *is = match deed {
                Deed::Freeze => Standing {
                    frozen: true,
                    ..*is
                },
                Deed::Resume | Deed::Halt | Deed::Hibernate => Standing {
                    frozen: false,
                    ..*is
                },
                Deed::Priority(level) => Standing { level, ..*is },
                Deed::Slow(_) => Standing {
                    slow: true,
                    level: Level::Idle,
                    ..*is
                },
                // What it had before is read with the next look.
                Deed::FullSpeed => Standing { slow: false, ..*is },
            };
        }
    }
}
