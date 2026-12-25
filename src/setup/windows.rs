// SPDX-License-Identifier: BSD-3-Clause
//! The questions as windows on the screen of the panels: first what was found,
//! then one window for each question, and last what was set. The questions,
//! the answers and what is done with them are those of the plain ones.

use super::ask::{ORDER, Summary, coming, nothing, owner, wrapped};
use super::look::{Item, Ways, World, look, way};
use super::steps::{Done, Question, Step};
use crate::live::{Heard, Meant, Stage, Typed, Window};
use std::io;

/// The columns of the text in a window. It fits the smallest screen.
const ROOM: usize = 74;

/// Where the windows are shown.
pub(super) trait Show {
    /// This window, while something takes its time.
    fn busy(&mut self, window: &Window) -> io::Result<()>;
    /// A new window comes: what was typed until now is not for it.
    fn fresh(&mut self);
    /// This window, until something is done at it.
    fn show(&mut self, window: &Window) -> io::Result<Heard>;
    /// Does this with the terminal as it was before the windows.
    fn away(&mut self, work: &mut dyn FnMut()) -> io::Result<()>;
}

impl Show for Stage {
    fn busy(&mut self, window: &Window) -> io::Result<()> {
        Stage::busy(self, window)
    }

    fn fresh(&mut self) {
        Stage::fresh(self);
    }

    fn show(&mut self, window: &Window) -> io::Result<Heard> {
        Stage::show(self, window)
    }

    fn away(&mut self, work: &mut dyn FnMut()) -> io::Result<()> {
        Stage::away(self, || {
            println!("\nWhat is asked now belongs to your key. The windows come back after it.\n");
            work();
        })
    }
}

/// How a window was left.
enum Way {
    On,
    Back,
    Stop,
}

/// What became of a step.
enum Fate {
    Done(Done),
    Skipped,
}

struct Setup<'a> {
    world: &'a World,
    to: &'a mut dyn Show,
    fates: [Option<Fate>; Step::ALL.len()],
}

/// Look, ask for what is missing, and give the list of what was set, or why
/// nothing was asked.
pub(super) fn run(world: &World, to: &mut dyn Show) -> io::Result<Vec<String>> {
    owner(world)?;
    let mut setup = Setup {
        world,
        to,
        fates: [const { None }; Step::ALL.len()],
    };
    setup.run()
}

impl Setup<'_> {
    fn run(&mut self) -> io::Result<Vec<String>> {
        // None: the first window.
        let mut at = None;
        loop {
            let way = match at {
                None => match self.first()? {
                    Ok(way) => way,
                    Err(told) => return Ok(told),
                },
                Some(at) => self.step(at)?,
            };
            at = match way {
                Way::Stop => return self.last().map(printed),
                Way::Back if at.is_none() => return self.last().map(printed),
                // To the one before that was asked, or to what was found.
                Way::Back => {
                    let before = at.unwrap_or(0);
                    (0..before).rfind(|i| self.fates[*i].is_some())
                }
                Way::On => {
                    let from = at.map_or(0, |at| at + 1);
                    let next = |i: &usize| Step::ALL[*i].wanted(self.world);
                    match (from..Step::ALL.len()).find(next) {
                        Some(next) => Some(next),
                        None => match self.end()? {
                            Ok(list) => return Ok(printed(list)),
                            Err(before) => before,
                        },
                    }
                }
            };
        }
    }

    /// What was found. An error is what to say when nothing is asked: what is
    /// left to do by hand, and why.
    fn first(&mut self) -> io::Result<Result<Way, Vec<String>>> {
        let title = "what this Aeon has";
        self.looking(title)?;
        let look = look(self.world);
        let nothing = nothing(self.world, &look);
        let lines = |items: &mut dyn Iterator<Item = &Item>, ways| -> Vec<_> {
            let texts = items.map(|item| item.text(ROOM, ways));
            texts
                .flat_map(|text| text.lines().map(str::to_owned).collect::<Vec<_>>())
                .collect()
        };
        let (ways, foot) = match nothing {
            Some(_) => (Ways::Cut, "Enter ends it"),
            None => (Ways::None, "Enter begins, Esc ends"),
        };
        let mut all = lines(&mut look.items.iter(), ways);
        all.push(String::new());
        let order = format!("One question at a time. {ORDER}");
        all.extend(wrapped(nothing.as_ref().unwrap_or(&order), ROOM));
        let way = self.text(title, String::new(), all, foot)?;
        Ok(nothing.map_or(Ok(way), |why| {
            let mut told = lines(&mut look.open(), Ways::Whole);
            told.push(why);
            Err(told)
        }))
    }

    /// A look takes a while, at a long ledger or a slow chip.
    fn looking(&mut self, title: &str) -> io::Result<()> {
        self.to.busy(&Window {
            title: title.into(),
            lines: vec!["Looking. This changes nothing.".into()],
            wide: ROOM,
            ..Window::default()
        })
    }

    /// The list of what was set, as a window. An error is the step to go back
    /// to.
    fn end(&mut self) -> io::Result<Result<Summary, Option<usize>>> {
        let list = self.last()?;
        let lines = list.lines(ROOM, Ways::Cut);
        let way = self.text("what was set", String::new(), lines, "Enter ends it")?;
        Ok(match way {
            Way::Back => Err((0..Step::ALL.len()).rfind(|i| self.fates[*i].is_some())),
            _ => Ok(list),
        })
    }

    fn last(&mut self) -> io::Result<Summary> {
        self.looking("what was set")?;
        let (mut set, mut skipped) = (Vec::new(), Vec::new());
        for (step, fate) in Step::ALL.into_iter().zip(&self.fates) {
            match fate {
                Some(Fate::Done(done)) => set.push((step, done.short.clone())),
                Some(Fate::Skipped) => skipped.push(step),
                None if step.wanted(self.world) => skipped.push(step),
                None => {}
            }
        }
        Ok(Summary::of(self.world, set, skipped))
    }

    /// A window that only tells something.
    fn text(
        &mut self,
        title: &str,
        place: String,
        lines: Vec<String>,
        foot: &str,
    ) -> io::Result<Way> {
        let mut window = Window {
            title: title.into(),
            place,
            lines,
            foot: foot.into(),
            wide: ROOM,
            ..Window::default()
        };
        self.to.fresh();
        loop {
            match self.to.show(&window)? {
                Heard::Stop => return Ok(Way::Stop),
                Heard::Skip | Heard::Meant(Meant::Take) => return Ok(Way::On),
                Heard::Meant(Meant::Back | Meant::Beside) => return Ok(Way::Back),
                Heard::Meant(Meant::At(to)) => window.at = to,
                Heard::Meant(_) => {}
            }
        }
    }

    /// `step 2 of 7`.
    fn place(&self, at: usize) -> String {
        let before = self.fates[..at].iter().flatten().count();
        let skipped = Step::ALL.into_iter().zip(&self.fates);
        let skipped = skipped.filter(|(_, fate)| matches!(fate, Some(Fate::Skipped)));
        let skipped: Vec<_> = skipped.map(|(step, _)| step).collect();
        let after = coming(self.world, &Step::ALL[at + 1..], &skipped);
        format!("step {} of {}", before + 1, before + 1 + after)
    }

    /// The questions of a step, or what came of it when it is done.
    fn step(&mut self, at: usize) -> io::Result<Way> {
        let step = Step::ALL[at];
        let place = self.place(at);
        if let Some(Fate::Done(done)) = &self.fates[at] {
            let mut lines: Vec<_> = wrapped(&format!("Done: {}", done.short), ROOM).collect();
            lines.extend(done.said.iter().flat_map(|line| wrapped(line, ROOM)));
            lines.extend(["".into(), "The same without setup:".into()]);
            lines.extend(way(step.command(), ROOM, Ways::Cut));
            return self.text(step.title(), place, lines, "Enter goes on, Esc goes back");
        }
        let (mut given, mut wrong) = (Vec::new(), Vec::new());
        // The answer that was taken back.
        let mut again = None;
        loop {
            let Some(question) = step.next(self.world, &given) else {
                if step.declined(&given) {
                    self.fates[at] = Some(Fate::Skipped);
                    return Ok(Way::On);
                }
                match self.carry(step, &given)? {
                    Ok(done) => {
                        let tells = !done.said.is_empty();
                        self.fates[at] = Some(Fate::Done(done));
                        return match tells {
                            true => self.step(at),
                            false => Ok(Way::On),
                        };
                    }
                    // The reason, and the step from its beginning.
                    Err(why) => {
                        wrong = vec![format!("That did not work: {why}")];
                        given.clear();
                        continue;
                    }
                }
            };
            let texts = (&*place, &*wrong, again.take());
            match self.ask(step, &question, &given, texts)? {
                Answer::Is(answer) => given.push(answer),
                Answer::Skip => {
                    self.fates[at] = Some(Fate::Skipped);
                    return Ok(Way::On);
                }
                Answer::Stop => return Ok(Way::Stop),
                Answer::Back => match given.pop() {
                    None => return Ok(Way::Back),
                    before => again = before,
                },
            }
            wrong.clear();
        }
    }

    /// One question, until there is an answer that can be used. `wrong` is
    /// what did not work before, and `typed` the answer that was taken back.
    fn ask(
        &mut self,
        step: Step,
        question: &Question,
        given: &[String],
        (place, wrong, mut typed): (&str, &[String], Option<String>),
    ) -> io::Result<Answer> {
        let mut wrong = wrong.to_vec();
        let mut asks = false;
        let chosen = typed.as_ref().unwrap_or(&question.usual);
        let mut on = question.rows.iter().position(|(word, _)| word == chosen);
        self.to.fresh();
        loop {
            let mut lines = Vec::new();
            for why in &wrong {
                lines.extend(wrapped(&crate::secrets::blank(why), ROOM));
                lines.push(String::new());
            }
            lines.extend(wrapped(&step.says(self.world).join(" "), ROOM));
            lines.push(String::new());
            lines.extend(wrapped(&question.ask, ROOM));
            let choice = !question.rows.is_empty();
            let window = Window {
                title: step.title().into(),
                place: place.into(),
                lines,
                rows: question
                    .rows
                    .iter()
                    .map(|(word, says)| format!("{word:<10}{says}"))
                    .collect(),
                on: on.unwrap_or(0),
                typed: (!choice).then(|| Typed::new("", &question.usual, typed.as_deref())),
                foot: match choice {
                    true => "Up Down or a click, then Enter".into(),
                    false if typed.is_none() => "Enter takes it, typing replaces it".into(),
                    false => "Enter takes it".into(),
                },
                wide: ROOM,
                asks,
                ..Window::default()
            };
            let meant = match self.to.show(&window)? {
                Heard::Stop => return Ok(Answer::Stop),
                Heard::Skip => return Ok(Answer::Skip),
                Heard::Meant(meant) => meant,
            };
            asks = meant == Meant::Ask;
            let answer = match meant {
                Meant::Back | Meant::Beside => return Ok(Answer::Back),
                Meant::On(i) => {
                    on = Some(i);
                    continue;
                }
                Meant::Typed(text) => {
                    typed = Some(text);
                    wrong.clear();
                    continue;
                }
                Meant::Take => match question.rows.get(on.unwrap_or(0)) {
                    Some((word, _)) => (*word).to_owned(),
                    None => typed.clone().unwrap_or_default(),
                },
                _ => continue,
            };
            let answer = match &typed {
                // It was wiped out: nobody meant what stood there.
                Some(line) if !choice && line.trim().is_empty() => {
                    Err("this needs an answer".into())
                }
                _ => question.read(&answer),
            };
            match answer.and_then(|answer| step.check(self.world, given, &answer)) {
                Ok(answer) => return Ok(Answer::Is(answer)),
                Err(why) => wrong = vec![why],
            }
        }
    }

    /// Does the step. A passphrase is never typed at a window: whoever keeps
    /// the key asks for it on the terminal itself.
    fn carry(&mut self, step: Step, given: &[String]) -> io::Result<Result<Done, String>> {
        if !matches!(step, Step::Identity | Step::Recovery) {
            return Ok(step.carry(self.world, given));
        }
        let mut done = None;
        let world = self.world;
        self.to
            .away(&mut || done = Some(step.carry(world, given)))?;
        done.ok_or_else(|| io::Error::other("the step was not done"))
    }
}

/// The list for the terminal, which stays there when the windows are gone.
fn printed(list: Summary) -> Vec<String> {
    list.lines(ROOM, Ways::Whole)
}

enum Answer {
    Is(String),
    Skip,
    Back,
    Stop,
}

#[cfg(test)]
#[path = "windows_tests.rs"]
mod tests;
