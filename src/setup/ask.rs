// SPDX-License-Identifier: BSD-3-Clause
//! The questions as plain lines, on any terminal and as wide as it is.

use super::look::{self, Look, Ways, World};
use super::steps::{Done, Step};
use crate::settings;
use std::io::{self, BufRead, Write};

/// Said when there is nothing to ask for.
pub(super) const SET: &str = "everything is set";

pub(super) const ORDER: &str =
    "Nothing is written before you answer, and each step is done when you did.";

/// Who is asked.
pub(super) trait Talk {
    fn say(&mut self, text: &str) -> io::Result<()>;
    /// The next line. None: there is nobody any more.
    fn hear(&mut self) -> io::Result<Option<String>>;
    fn width(&self) -> usize;
}

pub(super) struct Terminal;

impl Talk for Terminal {
    fn say(&mut self, text: &str) -> io::Result<()> {
        let mut out = io::stdout().lock();
        out.write_all(text.as_bytes())?;
        out.flush()
    }

    fn hear(&mut self) -> io::Result<Option<String>> {
        let mut line = String::new();
        let read = io::stdin().lock().read_line(&mut line)?;
        Ok((read > 0).then_some(line))
    }

    fn width(&self) -> usize {
        width()
    }
}

/// The columns of the terminal; 80 where there is none.
pub(super) fn width() -> usize {
    match crossterm::terminal::size() {
        Ok((columns, _)) if columns > 0 => usize::from(columns),
        _ => 80,
    }
}

/// `text` in lines of so many signs, cut between words where that is possible.
pub(super) fn wrapped(text: &str, room: usize) -> impl Iterator<Item = String> + use<> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut long = 0;
    for word in text.split_whitespace() {
        let mut letters: Vec<char> = word.chars().collect();
        if long > 0 && long + 1 + letters.len() > room {
            lines.push(std::mem::take(&mut line));
            long = 0;
        }
        while letters.len() > room {
            let rest = letters.split_off(room);
            lines.push(letters.into_iter().collect());
            letters = rest;
        }
        if long > 0 {
            line.push(' ');
            long += 1;
        }
        long += letters.len();
        line.extend(letters);
    }
    if long > 0 {
        lines.push(line);
    }
    lines.into_iter()
}

/// The lines that a command says, as wide as the terminal. One that begins
/// with a blank is a command, or a table, and stays as it is.
fn laid(line: &str, room: usize) -> Vec<String> {
    match line.starts_with(' ') {
        true => vec![line.to_owned()],
        false => wrapped(line, room).collect(),
    }
}

/// How the questions of a step ended.
enum End {
    Done(Done),
    Skipped,
    Stopped,
}

/// Only the owner is asked.
pub(super) fn owner(world: &World) -> io::Result<()> {
    match world.worker {
        true => Err(io::Error::other(
            "this runs inside a run of Aeon: only the owner sets Aeon up. aeon setup --check looks \
             and changes nothing",
        )),
        false => Ok(()),
    }
}

/// Why nothing is asked after this look, if so.
pub(super) fn nothing(world: &World, look: &Look) -> Option<String> {
    let why = if look.whole() {
        return Some(format!("{SET}. aeon setup --check shows every setting."));
    } else if settings::here().stops().is_some() {
        // Which ledger a step would write to may depend on that line.
        "The settings come first: mend what is wrong there, then type aeon setup again."
    } else if !Step::ALL.iter().any(|step| step.wanted(world)) {
        "There is nothing to ask for: what is wrong above is left to you."
    } else {
        return None;
    };
    Some(why.into())
}

/// How many of these steps are still to come.
pub(super) fn coming(world: &World, steps: &[Step], skipped: &[Step]) -> usize {
    // The key that is still to be made will lack a recovery key.
    let comes = |next: &&Step| {
        next.wanted(world)
            || **next == Step::Recovery
                && !skipped.contains(&Step::Identity)
                && Step::Identity.wanted(world)
    };
    steps.iter().filter(comes).count()
}

/// Look, ask for what is missing, and say what was set.
pub(super) fn run(world: &World, to: &mut dyn Talk) -> io::Result<()> {
    owner(world)?;
    to.say("Aeon looks first and changes nothing.\n\n")?;
    let first = look::look(world);
    let width = to.width();
    let room = width.saturating_sub(3).max(20);
    let nothing = nothing(world, &first);
    // What is not asked for has to be done by hand.
    let ways = match nothing {
        Some(_) => Ways::Whole,
        None => Ways::None,
    };
    for item in &first.items {
        to.say(&item.text(width, ways))?;
    }
    if let Some(why) = nothing {
        return to.say(&format!("\n{why}\n"));
    }
    to.say("\n")?;
    for text in [
        "One question at a time. Enter takes the answer in [ ], s skips a step, q stops.",
        ORDER,
    ] {
        for line in wrapped(text, width.saturating_sub(1).max(20)) {
            to.say(&format!("{line}\n"))?;
        }
    }
    let (mut set, mut skipped, mut stopped) = (Vec::new(), Vec::new(), false);
    for (at, step) in Step::ALL.into_iter().enumerate() {
        if !step.wanted(world) {
            continue;
        }
        if stopped {
            skipped.push(step);
            continue;
        }
        let done = set.len() + skipped.len();
        let all = done + 1 + coming(world, &Step::ALL[at + 1..], &skipped);
        to.say(&format!("\nStep {} of {all}: {}\n", done + 1, step.title()))?;
        for line in wrapped(&step.says(world).join(" "), room) {
            to.say(&format!("  {line}\n"))?;
        }
        match ask(world, to, step)? {
            End::Done(done) => {
                to.say(&format!("  Done: {}\n", done.short))?;
                for line in done.said.iter().flat_map(|line| laid(line, room)) {
                    to.say(&format!("  {line}\n"))?;
                }
                set.push((step, done.short));
            }
            End::Skipped => skipped.push(step),
            End::Stopped => {
                skipped.push(step);
                stopped = true;
            }
        }
    }
    let lines = Summary::of(world, set, skipped).lines(to.width(), Ways::Whole);
    to.say(&format!("\n{}\n", lines.join("\n")))
}

/// The questions of one step, and what it does with the answers. When that
/// fails the reason is told and the step begins again.
fn ask(world: &World, to: &mut dyn Talk, step: Step) -> io::Result<End> {
    loop {
        let mut given = Vec::new();
        while let Some(question) = step.next(world, &given) {
            to.say("\n")?;
            for (i, (word, says)) in question.rows.iter().enumerate() {
                to.say(&format!("  {}  {word:<9} {says}\n", i + 1))?;
            }
            let usual = match question.usual.is_empty() {
                true => String::new(),
                false => format!(" [{}]", question.usual),
            };
            to.say(&format!("{}{usual}: ", question.ask))?;
            let Some(line) = to.hear()? else {
                to.say("\n")?;
                return Ok(End::Stopped);
            };
            match line.trim() {
                "s" | "S" => return Ok(End::Skipped),
                "q" | "Q" => return Ok(End::Stopped),
                _ => {}
            }
            let answer = question.read(&line);
            match answer.and_then(|answer| step.check(world, &given, &answer)) {
                Ok(answer) => given.push(answer),
                Err(why) => to.say(&format!("  {}\n", crate::secrets::blank(&why)))?,
            }
        }
        if step.declined(&given) {
            return Ok(End::Skipped);
        }
        match step.carry(world, &given) {
            Ok(done) => return Ok(End::Done(done)),
            Err(why) => {
                let why = format!("That did not work: {why}");
                for line in wrapped(&why, to.width().saturating_sub(3).max(20)) {
                    to.say(&format!("  {line}\n"))?;
                }
            }
        }
    }
}

/// What was set, what was skipped, and what is left.
pub(super) struct Summary {
    set: Vec<(Step, String)>,
    skipped: Vec<Step>,
    after: Look,
}

impl Summary {
    pub fn of(world: &World, set: Vec<(Step, String)>, skipped: Vec<Step>) -> Self {
        Self {
            set,
            skipped,
            after: look::look(world),
        }
    }

    pub fn lines(&self, width: usize, ways: Ways) -> Vec<String> {
        let room = width.saturating_sub(28).max(20);
        let mut out: Vec<String> = Vec::new();
        let mut say = |head: &str, rows: Vec<(&str, Vec<String>)>| {
            if rows.is_empty() {
                return;
            }
            out.push(head.into());
            for (mut title, lines) in rows {
                for line in lines {
                    out.push(format!("  {title:<24} {line}"));
                    title = "";
                }
            }
            out.push(String::new());
        };
        let set = self.set.iter();
        let set = set.map(|(step, short)| (step.title(), wrapped(short, room).collect()));
        say("Set:", set.collect());
        let command = |step: &Step| {
            let lines = look::way(step.command(), room, ways);
            let bare = lines
                .iter()
                .map(|line| line[look::ARROW.len()..].to_owned());
            (step.title(), bare.collect())
        };
        let skipped = self.skipped.iter().map(command);
        say("Skipped, with the command for later:", skipped.collect());
        let skipped = |step| self.skipped.contains(&step);
        let left = self.after.open();
        let left = left.filter(|item| !item.step.is_some_and(skipped));
        let left = left.map(|item| {
            let said = wrapped(&item.said, room);
            let way = look::way(&item.way, room, ways);
            (item.name, said.chain(way).collect())
        });
        say("Left to you:", left.collect());
        out.push(match self.after.whole() {
            true => format!("{SET}. aeon opens the screen."),
            false => "aeon setup asks again for what is still missing.".into(),
        });
        out
    }
}
