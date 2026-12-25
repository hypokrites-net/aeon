// SPDX-License-Identifier: BSD-3-Clause
//! F9. Before a pause the view says how many of the agents it can hold, and
//! after it, in one sentence that fits the line, what is held and what is
//! not. The agents stand in a window that Enter opens, one a line. Every
//! question is a window whose first choice is No.
use super::{
    Snapshot, actions,
    errand::Errand,
    jobs::{self, Pick},
    keys::{self, Act},
    label,
    panels::{Meant, Typed, Window},
    panes, zombies,
};
use crate::run::acts::{Deed, Target};
use crate::run::pause::{self, Command, Offer, Report, Selector};
use std::{io, path::Path};

/// The choices of every question. The first one changes nothing that runs.
const CHOICES: [&str; 2] = ["No", "Yes"];
const CHOOSE: &str = "Enter chooses, Esc leaves";
const WRONG: &str = "Use a positive time such as 50m or 2h";
/// What a run answers that ended before it could.
const ENDED: &str = "already ended";

/// What becomes of the runs in the background when the view is quit.
const LEAVE: [&str; 2] = ["Leave them running", "Stop them all"];

/// How far the end of the view is.
#[derive(Debug, Default, PartialEq)]
pub(super) enum End {
    /// Nobody asked for it, or the question about the runs stands.
    #[default]
    No,
    /// The question is answered: the view ends.
    Now,
    /// It ends when these runs have; so many did not.
    After { left: Vec<Target>, failed: usize },
}

/// What came of a pause or a resume.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Told {
    /// All of the sentence, for a window: it may take more than a line there.
    whole: String,
    /// The same for the one line, the longest first.
    forms: Vec<String>,
    /// The agents, one a line: who it is, what it works at, and what holds
    /// it or can be done about it.
    lines: Vec<[String; 3]>,
}

impl Told {
    /// The longest form that fits `width` cells, else the shortest.
    fn sentence(&self, width: usize) -> &str {
        let fits = |form: &&String| form.chars().count() <= width;
        let found = self.forms.iter().find(fits).or(self.forms.last());
        found.map_or("", String::as_str)
    }

    /// The lines in `room` cells, in columns. A long name gives way, so that
    /// what can be done stays whole.
    fn listed(&self, room: usize) -> Vec<String> {
        let wide = |part: usize| {
            let cells = self.lines.iter().map(|line| line[part].chars().count());
            cells.max().unwrap_or(0)
        };
        let (who, what) = (wide(0), wide(2));
        let name = wide(1).min(room.saturating_sub(who + what + 4).max(8));
        let line = |[a, b, what]: &[String; 3]| {
            let b = panes::cut(b, name);
            format!("{a:<who$}  {b:<name$}  {what}").trim().to_owned()
        };
        self.lines.iter().map(line).collect()
    }

    /// `mains` say the same, the longest first. What is said of new runs
    /// leaves after the longer ones, and how to see the list before it.
    fn of(mains: Vec<String>, new: &str, lines: Vec<[String; 3]>) -> Self {
        let enter = match lines.is_empty() {
            true => "",
            false => " Enter lists them.",
        };
        let with_all = mains.iter().map(|main| format!("{main}{new}{enter}"));
        let mut forms: Vec<_> = with_all.collect();
        let last = mains.last().cloned().unwrap_or_default();
        forms.extend([format!("{last}{new}"), last]);
        forms.dedup();
        let whole = format!("{}{new}", mains.first().map_or("", String::as_str));
        Self {
            whole,
            forms,
            lines,
        }
    }
}

/// What F9 asks, or tells, until it is answered; and what is asked before
/// the view ends.
pub(super) enum Prompt {
    /// What becomes of the runs in the background.
    Quit { on: usize },
    /// Whether to stop them all, really.
    Halt { on: usize },
    /// Whether to pause: so many of so many agents can be held.
    All { on: usize, held: usize, of: usize },
    /// Whether all may go on.
    Resume { on: usize },
    /// A pause without an end that holds no run, found when the view starts.
    Forgotten { on: usize },
    /// For how long: everything, or the run of this name.
    Duration {
        selector: Selector,
        name: String,
        typed: String,
        wrong: bool,
    },
    /// A build outside the runs, to pause separately; then what was told.
    Build {
        offers: Vec<Offer>,
        on: usize,
        told: Told,
    },
    /// What came of it. `open` is the first line of its window that shows;
    /// None while only the sentence stands.
    Told { told: Told, open: Option<usize> },
}

/// Where an agent runs.
enum Place {
    /// In a process of its own.
    Own,
    /// Inside a session that has a row of its own.
    Session,
    /// Inside the app of this provider.
    App(String),
}

/// An agent that runs now, as a pause sees it.
struct One {
    who: String,
    name: String,
    /// The run of Aeon that carries it.
    run: Option<String>,
    place: Place,
}

impl One {
    /// Why no pause holds it, and what can be done where it runs.
    fn outside(&self, actions: bool) -> String {
        match (&self.place, actions) {
            (Place::Own, true) => "not started by Aeon; F3, then F6 freezes it".into(),
            (Place::Own, false) => "not started by Aeon; stop it where it runs".into(),
            (Place::Session, _) => "inside another session; it stops with that one".into(),
            (Place::App(app), _) => format!("inside the {app} app; only the app can stop it"),
        }
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// What can be held, before it is asked for.
fn can_hold(held: usize, of: usize) -> [String; 2] {
    let ask = match held {
        0 => "Hold new runs only?",
        _ => "Pause them, and hold new runs?",
    };
    let can = match (held, of) {
        (_, 0) => "No agent is running.".into(),
        (0, 1) => "Aeon can not hold the 1 agent: it did not start it.".into(),
        (0, of) => format!("Aeon can hold none of the {of} agents: it started none of them."),
        (held, of) if held == of => {
            format!("Aeon can hold all {of} agent{}.", plural(of))
        }
        (held, of) => format!("Aeon can hold {held} of {of} agents: the ones it started."),
    };
    [can, ask.into()]
}

/// A pause of everything, as it was answered: who is held, who is not.
fn pause_said(held: usize, failed: usize, of: usize) -> Vec<String> {
    let rest = of.saturating_sub(held + failed);
    let short = format!("Paused {held} of {of}.");
    let agents = format!("Paused {held} of {of} agents.");
    match (held, failed, of) {
        (_, _, 0) => vec![
            "Nothing paused: no agent is running.".into(),
            "Nothing paused.".into(),
        ],
        (0, 0, 1) => vec![
            "Nothing paused: this agent was not started by Aeon.".into(),
            "Nothing paused: 1 agent is not Aeon's.".into(),
            "Nothing paused.".into(),
        ],
        (0, 0, of) => vec![
            format!("Nothing paused: these {of} agents were not started by Aeon."),
            format!("Nothing paused: {of} agents are not Aeon's."),
            "Nothing paused.".into(),
        ],
        (0, failed, of) => vec![
            format!("Nothing paused: {failed} of {of} agents could not be paused."),
            "Nothing paused.".into(),
        ],
        (held, 0, of) if held == of => match of {
            1 => vec!["Paused the 1 agent.".into()],
            _ => vec![format!("Paused all {of} agents.")],
        },
        (_, 0, _) => {
            let others = match rest {
                1 => "the other one was".into(),
                n => format!("the other {n} were"),
            };
            let why = format!("Paused {held} of {of} agents; {others} not started by Aeon.");
            vec![why, agents, short]
        }
        _ => {
            let why = format!("Paused {held} of {of} agents; {failed} could not be paused.");
            vec![why, agents, short]
        }
    }
}

impl Snapshot {
    /// Every agent that runs now, and every run of Aeon without one.
    fn agents_now(&self) -> Vec<One> {
        let jobs = jobs::all(self);
        let carried = |pid: Option<u32>| pid.and_then(|pid| jobs::managed(self, pid));
        let one = |job: &super::runs::Run| {
            let pid = job.pid();
            let hosts = jobs.iter().any(|j| !j.inside() && j.pid() == pid);
            let place = match (job.inside(), hosts) {
                (false, _) => Place::Own,
                (true, true) => Place::Session,
                (true, false) => {
                    let app = job.provider.split(" (").next().unwrap_or_default();
                    Place::App(label(app, 24))
                }
            };
            let who = job.who.split('\u{b7}').next().unwrap_or_default();
            let name = match (job.kind().0.as_str(), job.quoted()) {
                ("-", None) => format!("#{}", job.id),
                ("-", Some(title)) => title,
                (kind, None) => kind.to_owned(),
                (kind, Some(title)) => format!("{kind} {title}"),
            };
            One {
                who: label(who, 16),
                name: label(&name, 40),
                run: carried(pid).map(|r| r.id.clone()),
                place,
            }
        };
        let mut all: Vec<_> = jobs.iter().map(one).collect();
        // What Aeon runs that is no agent it knows: it can be held, too.
        let known = |r: &&pause::Run| jobs.iter().any(|j| carried(j.pid()) == Some(*r));
        for run in self.pauses.runs.iter().filter(|r| !known(r)) {
            let name = match run.task.as_str() {
                "" => &run.id,
                task => task,
            };
            all.push(One {
                who: label(&run.agent, 16),
                name: label(name, 40),
                run: Some(run.id.clone()),
                place: Place::Own,
            });
        }
        all
    }

    /// Since when, as the windows say it; nothing where no file tells.
    fn since(&self, at: u64) -> String {
        let then = i64::try_from(at).ok().filter(|t| *t > 0);
        let then = then.and_then(chrono::DateTime::from_timestamp_millis);
        let Some(then) = then else {
            return String::new();
        };
        match then.date_naive() == self.now.date_naive() {
            true => then.format(" since %H:%M UTC").to_string(),
            false => then
                .format(" since %d %b %H:%M UTC")
                .to_string()
                .to_uppercase()
                .replace(" SINCE ", " since "),
        }
    }

    /// What the first line says of a pause that is on, in both views.
    pub(super) fn paused_word(&self) -> Option<String> {
        let now = self.now.timestamp_millis().max(0) as u64;
        self.pauses.header().map(|hold| hold.headline(now))
    }

    /// Whether F9 lets go on what is held: the selected run of Aeon if it is
    /// paused, else everything while a pause is on.
    fn resumes(&self) -> bool {
        match self.own_run() {
            Some(run) => run.paused,
            None => self.pauses.header().is_some(),
        }
    }

    /// The word of F9 in the menu line.
    pub(super) fn pause_word(&self) -> &'static str {
        if self.resumes() { "Resume" } else { "Pause" }
    }

    /// The selected row, where it is a run of Aeon's own.
    pub(super) fn own_run(&self) -> Option<&pause::Run> {
        let Some(Pick::Job(_, id)) = &self.view.selected else {
            return None;
        };
        jobs::managed(self, id.parse().ok()?)
    }

    /// F9: a run of Aeon alone, else everything, after a question.
    pub(super) fn pause_key(&mut self) {
        if let Some(run) = self.own_run() {
            let selector = Selector::Run(run.id.clone());
            if run.paused {
                return self.submit_pause(selector, true, None);
            }
            self.view.pause = Some(Prompt::Duration {
                selector,
                name: self.subject(),
                typed: String::new(),
                wrong: false,
            });
            return;
        }
        self.view.pause = Some(match self.pauses.header() {
            Some(_) => Prompt::Resume { on: 0 },
            None => {
                let all = self.agents_now();
                let held = all.iter().filter(|one| one.run.is_some()).count();
                let of = all.len();
                Prompt::All { on: 0, held, of }
            }
        });
    }

    /// Nothing else takes the keys: no window, line or question is open.
    fn free(&self) -> bool {
        let v = &self.view;
        let open = [
            v.form.is_some() || v.settings.is_some() || v.help.is_some(),
            v.page.is_some() || v.detail.is_some() || v.window.is_some(),
            v.confirm.is_some() || v.editing || v.menu.is_some(),
            v.board.as_ref().is_some_and(|board| board.picks()),
        ];
        !open.contains(&true)
    }

    /// A look is in. A pause that nothing ends is asked about again, once:
    /// by the first look that finds one, as soon as nothing else is open. A
    /// question about one that is gone, or holds something now, leaves.
    pub(super) fn look_at_pause(&mut self) {
        let forgotten = self.pauses.forgotten().is_some();
        if matches!(self.view.pause, Some(Prompt::Forgotten { .. })) && !forgotten {
            self.view.pause = None;
        }
        if self.view.pause_seen || !forgotten {
            // One that is asked for from now on is known to whoever asked.
            self.view.pause_seen = true;
            return;
        }
        if self.view.pause.is_none() && self.free() {
            self.view.pause_seen = true;
            self.view.pause = Some(Prompt::Forgotten { on: 0 });
        }
    }

    fn submit_pause(&mut self, selector: Selector, resume: bool, ms: Option<u64>) {
        self.view.wants.push(Errand::Pause(Command {
            selector,
            resume,
            ms,
        }));
        self.view.said = Some(if resume { "Resuming..." } else { "Pausing..." }.into());
    }

    /// The window of a pause that is open; None while only a sentence stands.
    pub(super) fn hold_window(&self) -> Option<Window> {
        let prompt = self.view.pause.as_ref()?;
        let room = panes::width(self.size).saturating_sub(4).min(76);
        let wrapped = |texts: &[&str]| {
            let mut lines = Vec::new();
            for text in texts {
                panes::wrap(&mut lines, text, room);
            }
            lines
        };
        let asks = |lines: Vec<String>, on: usize| Window {
            lines,
            rows: CHOICES.map(String::from).into(),
            on,
            foot: CHOOSE.into(),
            ..Window::default()
        };
        let now = self.now.timestamp_millis().max(0) as u64;
        let mut window = match prompt {
            Prompt::Told { open: None, .. } => return None,
            Prompt::Quit { on } => {
                let alive = match self.background().count() {
                    0 => "No run is alive in the background any more.".into(),
                    1 => "1 run is alive in the background.".into(),
                    n => format!("{n} runs are alive in the background."),
                };
                Window {
                    title: "quit".into(),
                    rows: LEAVE.map(String::from).into(),
                    ..asks(wrapped(&[&alive, "Quit Aeon and"]), *on)
                }
            }
            Prompt::Halt { on } => {
                let ask = match self.background().count() {
                    1 => "Stop the 1 run in the background?".into(),
                    n => format!("Stop all {n} runs in the background?"),
                };
                let cost = "What they have not finished stays undone.";
                Window {
                    title: "quit".into(),
                    ..asks(wrapped(&[&ask, cost]), *on)
                }
            }
            Prompt::All { on, held, of } => {
                let [can, ask] = can_hold(*held, *of);
                asks(wrapped(&[&can, &ask]), *on)
            }
            Prompt::Resume { on } => {
                let hold = self.pauses.header().unwrap_or_default();
                let held = self.pauses.runs.iter().filter(|r| r.hold.is_some());
                let mut what = match held.count() {
                    0 => "no run".to_owned(),
                    n => format!("{n} run{}", plural(n)),
                };
                match self.pauses.builds() {
                    0 => {}
                    n => what.push_str(&format!(" and {n} build{}", plural(n))),
                }
                let holds = match (what.as_str(), self.pauses.all.is_some()) {
                    ("no run", _) => "It holds no run, only new ones.".into(),
                    (what, true) => format!("It holds {what}, and new ones."),
                    (what, false) => format!("It holds {what}."),
                };
                let end = match hold.until {
                    None => "until you resume".into(),
                    Some(_) => format!("for {} more", hold.left(now)),
                };
                let on_since = format!("A pause is on{}, {end}.", self.since(hold.since));
                asks(wrapped(&[&on_since, &holds, "Resume now?"]), *on)
            }
            Prompt::Forgotten { on } => {
                let since = self.pauses.forgotten().map_or(0, |hold| hold.since);
                let found = format!(
                    "A pause without an end is on{} and holds no run.",
                    self.since(since)
                );
                let new = "New runs wait until you resume.";
                asks(wrapped(&[&found, new, "Keep holding new runs?"]), *on)
            }
            Prompt::Duration {
                name, typed, wrong, ..
            } => {
                let what = match name.as_str() {
                    "" => "For how long?".into(),
                    name => format!("Pause {name} for how long?"),
                };
                let mut texts = vec![what.as_str(), "50m, 2h or 90s. Empty: until you resume."];
                texts.extend(wrong.then_some(WRONG));
                Window {
                    lines: wrapped(&texts),
                    typed: Some(Typed::new("For", "", Some(typed))),
                    foot: "Enter pauses, Esc leaves".into(),
                    ..Window::default()
                }
            }
            Prompt::Build { offers, on, told } => {
                let offer = offers.first()?;
                let ask = format!("Pause the build {} #{} separately?", offer.name, offer.pid);
                asks(wrapped(&[&told.whole, "", &ask]), *on)
            }
            Prompt::Told {
                told,
                open: Some(at),
            } => {
                let mut lines = wrapped(&[&told.whole, ""]);
                // The list may be as wide as the screen.
                lines.extend(told.listed(panes::width(self.size).saturating_sub(4)));
                Window {
                    lines,
                    at: *at,
                    foot: "Esc closes".into(),
                    ..Window::default()
                }
            }
        };
        if window.title.is_empty() {
            window.title = "pause".into();
        }
        Some(window)
    }

    /// A window of a pause is open: the keys are its own.
    pub(super) fn holds_keys(&self) -> bool {
        !matches!(
            self.view.pause,
            None | Some(Prompt::Told { open: None, .. })
        )
    }

    /// The sentence of what came of a pause, as it fits the line.
    pub(super) fn hold_line(&self) -> Option<String> {
        let room = panes::width(self.size).saturating_sub(2);
        match self.view.pause.as_ref()? {
            Prompt::Told { told, open: None } => Some(told.sentence(room).to_owned()),
            _ => None,
        }
    }

    /// The open window as plain lines, and the first one that shows, for a
    /// view without windows. What its keys do stands in the key bar.
    pub(super) fn hold_text(&self) -> Option<(Vec<String>, usize)> {
        let window = self.hold_window()?;
        let height = usize::from(self.rows()).max(1);
        let said = window.lines.len();
        let at = match (window.takes(), &window.typed) {
            // What is chosen or typed shows, however few the rows.
            (true, typed) => {
                let on = if typed.is_some() { 0 } else { window.on };
                (said + usize::from(said > 0) + on + 1).saturating_sub(height)
            }
            (false, _) => window.at,
        };
        Some((window.text(panes::width(self.size)), at))
    }

    /// A key while a pause asks or tells. None: the key is not for it, and
    /// does what it does elsewhere. Else whether it ends the view.
    pub(super) fn hold_key(&mut self, code: u8, logs: &Path) -> Option<bool> {
        if !self.holds_keys() {
            // The sentence leaves with the next key. Enter opens its list,
            // unless something else is open that Enter is for.
            let Prompt::Told { told, .. } = self.view.pause.take()? else {
                return None;
            };
            let enter = keys::act(code) == Some(Act::Details);
            if !enter || told.lines.is_empty() || !self.free() {
                return None;
            }
            let open = Some(0);
            self.view.pause = Some(Prompt::Told { told, open });
            return Some(false);
        }
        if code == keys::CTRL_C || code == keys::F10 {
            // Asked already: whoever insists quits, and stops nothing.
            if let Some(Prompt::Quit { .. } | Prompt::Halt { .. }) = self.view.pause.take() {
                self.view.end = End::Now;
            }
            return Some(true);
        }
        // Yes and no are no answers to what becomes of the runs.
        let asks = !matches!(self.view.pause, Some(Prompt::Quit { .. }))
            && self.hold_window().is_some_and(|w| !w.rows.is_empty());
        match code {
            b'y' | b'Y' | b'n' | b'N' if asks => {
                self.hold_meant(Meant::On(usize::from(matches!(code, b'y' | b'Y'))));
                self.hold_meant(Meant::Take);
            }
            _ => {
                self.over_key(code, logs);
            }
        }
        Some(false)
    }

    /// A click while a pause asks or tells: it is the pause's own. One while
    /// only the sentence stands takes that away and does nothing else: the
    /// rows are not where they will be without it.
    pub(super) fn hold_click(&mut self, x: u16, y: u16, logs: &Path) {
        if !self.holds_keys() {
            self.view.pause = None;
        } else if let Some(screen) = self.board_screen() {
            self.over_click(screen.at(x, y), logs);
        }
    }

    /// What was meant with the open window.
    pub(super) fn hold_meant(&mut self, meant: Meant) {
        let Some(mut prompt) = self.view.pause.take() else {
            return;
        };
        if meant == Meant::Take {
            return self.hold_taken(prompt);
        }
        match (&mut prompt, meant) {
            // Escape and a click beside it: nothing is paused or resumed.
            (Prompt::Build { told, .. }, Meant::Back | Meant::Beside | Meant::Ask) => {
                let told = std::mem::take(told);
                self.view.pause = Some(Prompt::Told { told, open: None });
                return;
            }
            (_, Meant::Back | Meant::Beside | Meant::Ask) => return,
            (
                Prompt::All { on, .. }
                | Prompt::Resume { on }
                | Prompt::Forgotten { on }
                | Prompt::Quit { on }
                | Prompt::Halt { on }
                | Prompt::Build { on, .. },
                Meant::On(to),
            ) => *on = to.min(CHOICES.len() - 1),
            (Prompt::Told { open: Some(at), .. }, Meant::At(to)) => *at = to,
            (Prompt::Duration { typed, wrong, .. }, Meant::Typed(text)) => {
                let time = |b: u8| b.is_ascii_digit() || b"hms".contains(&b);
                if text.len() <= 16 && text.bytes().all(time) {
                    *typed = text;
                }
                *wrong = false;
            }
            _ => {}
        }
        self.view.pause = Some(prompt);
    }

    /// Enter on what is chosen or typed.
    fn hold_taken(&mut self, prompt: Prompt) {
        let yes = 1;
        match prompt {
            Prompt::All { on, .. } if on == yes => {
                self.view.pause = Some(Prompt::Duration {
                    selector: Selector::All,
                    name: String::new(),
                    typed: String::new(),
                    wrong: false,
                });
            }
            // Not kept: it is lifted, if it still holds nothing.
            Prompt::Forgotten { on } if on != yes => {
                if self.pauses.forgotten().is_some() {
                    self.submit_pause(Selector::All, true, None);
                }
            }
            Prompt::Resume { on } if on == yes => self.submit_pause(Selector::All, true, None),
            Prompt::Quit { on } if on == yes => {
                self.view.pause = Some(Prompt::Halt { on: 0 });
            }
            Prompt::Quit { .. } => self.view.end = End::Now,
            Prompt::Halt { on } if on == yes => self.halt_all(),
            Prompt::Halt { .. } => {}
            Prompt::All { .. } | Prompt::Resume { .. } | Prompt::Forgotten { .. } => {}
            Prompt::Duration {
                selector,
                name,
                typed,
                ..
            } => {
                let ms = pause::duration(&typed);
                if typed.is_empty() || ms.is_some() {
                    return self.submit_pause(selector, false, ms);
                }
                // A time that is none stays in the line and pauses nothing.
                self.view.pause = Some(Prompt::Duration {
                    selector,
                    name,
                    typed,
                    wrong: true,
                });
            }
            Prompt::Build {
                mut offers,
                on,
                told,
            } => {
                let offer = offers.remove(0);
                if on == yes {
                    self.view.wants.push(Errand::Build(offer));
                }
                self.view.pause = Some(match offers.is_empty() {
                    true => Prompt::Told { told, open: None },
                    false => Prompt::Build {
                        offers,
                        on: 0,
                        told,
                    },
                });
            }
            Prompt::Told { .. } => {}
        }
    }

    /// Whether the view ends now that a key said so. While runs without a
    /// window go on it asks first what becomes of them; a second time, and
    /// while it stops them, it ends at once.
    pub(super) fn ends(&mut self) -> bool {
        if self.view.end == End::No && self.background().next().is_some() {
            self.view.pause = Some(Prompt::Quit { on: 0 });
            return false;
        }
        true
    }

    /// Stop every run in the background, and end the view after them.
    fn halt_all(&mut self) {
        let runs = self.background();
        let runs: Vec<_> = runs.map(|(r, of)| (of, zombies::called(r))).collect();
        self.view.end = match runs.is_empty() {
            true => End::Now,
            false => End::After {
                left: runs.iter().map(|(target, _)| target.clone()).collect(),
                failed: 0,
            },
        };
        for (target, name) in runs {
            // One that is being halted already ends without a second word.
            let busy = |(of, line): &(Target, String)| {
                *of == target && *line == actions::doing(Deed::Halt, &name)
            };
            if !self.view.doing.iter().any(busy) {
                let line = actions::doing(Deed::Halt, &name);
                self.view.doing.push((target.clone(), line));
                let halt = Errand::Act(Deed::Halt, target, name);
                self.view.wants.push(halt);
            }
        }
    }

    /// A run was halted, or not. What to say when the view stays for that.
    pub(super) fn halted_for_end(&mut self, target: &Target, ended: bool) -> Option<String> {
        let End::After { left, failed } = &mut self.view.end else {
            return None;
        };
        let before = left.len();
        left.retain(|of| of != target);
        *failed += usize::from(left.len() < before && !ended);
        if !left.is_empty() {
            return None;
        }
        let failed = *failed;
        self.view.end = if failed == 0 { End::Now } else { End::No };
        (failed > 0).then(|| {
            let runs = plural(failed);
            format!(
                "{failed} run{runs} could not be stopped, so Aeon stays: x stops one, F10 quits"
            )
        })
    }

    /// A pause or a resume was answered: say it in a sentence, and keep the
    /// agents for the window.
    pub(super) fn paused(&mut self, result: io::Result<Report>) {
        let report = match result {
            Ok(report) => report,
            Err(e) => {
                self.view.said = Some(e.to_string());
                return;
            }
        };
        let told = self.tells(&report);
        // In place of the line that said it was under way.
        self.view.said = None;
        self.view.pause = Some(match report.offers.is_empty() {
            true => Prompt::Told { told, open: None },
            false => Prompt::Build {
                offers: report.offers,
                on: 0,
                told,
            },
        });
    }

    /// The sentence and the lines of what a command came to.
    fn tells(&self, report: &Report) -> Told {
        let all = self.agents_now();
        let asked = report.asked.as_ref();
        let everything = asked.is_none_or(|c| c.selector == Selector::All);
        let resume = asked.is_some_and(|c| c.resume);
        // A run as its row calls it, else as its `aeon run` was told.
        let named = |id: &str| {
            let row = all.iter().find(|one| one.run.as_deref() == Some(id));
            let target = report.targets.iter().find(|t| t.id == id);
            match (row, target) {
                (Some(one), _) => format!("{} by {}", one.name, one.who),
                (None, Some(t)) if !t.task.is_empty() => {
                    format!("{} by {}", label(&t.task, 40), label(&t.agent, 16))
                }
                _ => label(id, 40),
            }
        };
        let failed = |status: &str| status.starts_with("could not");
        if !everything {
            let said = |(id, status): (&str, &str)| match status {
                "paused" => format!("Paused {}.", named(id)),
                "resumed" => format!("Resumed {}.", named(id)),
                status => format!("{}: {status}", named(id)),
            };
            let mut all: Vec<_> = report.answers().map(said).collect();
            let first = match all.len() {
                0 => "No matching runs".into(),
                1 => all.remove(0),
                n => format!("{n} runs were asked."),
            };
            let lines = all
                .into_iter()
                .map(|line| [String::new(), line, String::new()]);
            return Told::of(vec![first], "", lines.collect());
        }
        // Only the runs count as runs: a build that went on is none.
        let count = |is: &dyn Fn(&str) -> bool| {
            let runs = report.targets.iter();
            runs.filter(|t| is(&t.status)).count()
        };
        if resume {
            let of = report.targets.len();
            let mains = match (count(&|s| s == "resumed"), count(&failed)) {
                (0, 0) => vec![
                    "The pause is lifted: new runs start again.".into(),
                    "The pause is lifted.".into(),
                ],
                (n, 0) => vec![
                    format!("Resumed {n} run{}: the pause is lifted.", plural(n)),
                    format!("Resumed {n} run{}.", plural(n)),
                ],
                (n, not) => vec![
                    format!("Resumed {n} of {of} runs; {not} could not be resumed."),
                    format!("Resumed {n} of {of} runs."),
                ],
            };
            let line = |(id, status): (&str, &str)| [String::new(), named(id), status.into()];
            return Told::of(mains, "", report.answers().map(line).collect());
        }
        let answer = |id: &str| {
            let target = report.targets.iter().find(|t| t.id == id);
            target.map(|t| t.status.as_str())
        };
        let mut rows = Vec::new();
        for one in &all {
            let what = match &one.run {
                None => one.outside(self.view.actions),
                Some(id) => match answer(id) {
                    // It ended since the last look, or while it was asked:
                    // it is no agent that runs.
                    None | Some(ENDED) => continue,
                    Some(status) => status.to_owned(),
                },
            };
            rows.push([one.who.clone(), one.name.clone(), what]);
        }
        // What was asked and has no row yet, or is no agent that Aeon knows.
        let known = |id: &str| all.iter().any(|one| one.run.as_deref() == Some(id));
        let more = report.targets.iter().filter(|t| !known(&t.id));
        for t in more.filter(|t| t.status != ENDED) {
            let name = if t.task.is_empty() { &t.id } else { &t.task };
            rows.push([label(&t.agent, 16), label(name, 40), t.status.clone()]);
        }
        let held = rows.iter().filter(|row| row[2] == "paused").count();
        let not = rows.iter().filter(|row| failed(&row[2])).count();
        let new = match report.all {
            Some(_) => " New runs are held.",
            None => "",
        };
        Told::of(pause_said(held, not, rows.len()), new, rows)
    }
}

#[cfg(test)]
#[path = "hold_tests.rs"]
mod tests;
