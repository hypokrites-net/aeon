// SPDX-License-Identifier: BSD-3-Clause
//! What the live view shows of runs that are lost, orphan, leftover
//! or stalled (`run::condition`), and of agents whose session is gone. The
//! scan has a thread of its own; it also closes lost runs in the event log.
use super::{
    Snapshot,
    jobs::Pick,
    label,
    panels::table::{self, Row, Table},
    panes::{self, Columns},
    procs,
    worker::Worker,
};
use crate::run::condition::{self, Kind, Living, Member, Zombie};
use crate::{
    Lifetime,
    run::{
        acts::{self, Deed, Target},
        pause,
    },
    words::age,
};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    time::{Duration, Instant},
};

const EVERY: Duration = Duration::from_secs(10);
/// What a run is called from its end to the next scan.
pub(super) const STOPPED: &str = "stopped";

/// The run to stop: its ID and the folder of its log.
pub(super) type Stop = (String, PathBuf);

#[derive(Clone, Default)]
struct Answer {
    zombies: Vec<Zombie>,
    living: Vec<Living>,
}

pub(super) struct Scans {
    worker: Option<Worker<(), Answer>>,
    asked: Option<Instant>,
}

impl Scans {
    pub fn new(state: Option<PathBuf>) -> Self {
        let mut watch = condition::Watch::default();
        let mut answer = Answer::default();
        let read = move |state: &PathBuf| {
            // What cannot be read now is no news.
            if let Ok(m) = condition::machine()
                && let Ok(found) = watch.scan(state, &m)
            {
                answer.zombies = found;
                answer.living = watch.living(&m);
            }
            answer.clone()
        };
        let worker = state.and_then(|state| {
            let mut read = read;
            Worker::new("aeon-zombies", move |()| read(&state))
        });
        Self {
            worker,
            asked: None,
        }
    }

    /// Scan again with the next look.
    pub fn renew(&mut self) {
        self.asked = None;
    }

    /// The newest scan: runs in a condition, and runs that are carried.
    pub fn poll(&mut self, now: Instant, wait: Duration) -> (Vec<Zombie>, Vec<Living>) {
        let Some(worker) = &mut self.worker else {
            return Default::default();
        };
        let due = self.asked.is_none_or(|t| now.duration_since(t) >= EVERY);
        let mut answer = worker.answer();
        if due && worker.idle() {
            self.asked = Some(now);
            worker.ask((), wait);
            answer = worker.answer();
        }
        (answer.zombies, answer.living)
    }
}

/// Which session each headless agent was started from, as long as the view
/// saw both: the OS forgets a parent that left.
#[derive(Default)]
pub(super) struct Sessions(BTreeMap<Lifetime, (Lifetime, i64)>);

impl Sessions {
    /// The agents whose session has gone. `now` in milliseconds.
    pub fn look(&mut self, s: &crate::Snapshot, now: i64) -> Vec<Zombie> {
        let life = |pid: u32| {
            let start = s.processes.get(&pid)?.start;
            Some(Lifetime {
                boot: s.boot,
                pid,
                start,
            })
        };
        let lives = |id: &Lifetime| life(id.pid) == Some(*id);
        self.0.retain(|agent, _| lives(agent));
        for (&pid, p) in &s.processes {
            let headless = p.command.as_ref().and_then(super::origin::headless);
            if headless.is_none() || p.entry.is_none() {
                continue;
            }
            if let (Some(agent), Some(session)) = (life(pid), session(s, pid).and_then(life)) {
                self.0.entry(agent).or_insert((session, now));
            }
        }
        let gone = self.0.iter().filter(|(_, (session, _))| !lives(session));
        gone.map(|(agent, (session, seen))| {
            let p = &s.processes[&agent.pid];
            let image = p.command.as_ref().map_or("", |c| c.image.as_str());
            let name = crate::words::file_name(image);
            let entry = p.entry.map(|e| e.agent());
            let title = entry
                .and_then(super::feed::process_title)
                .unwrap_or("Other");
            let member = Member::outside(agent.pid, agent.start, name, p.resident_bytes);
            Zombie {
                kind: Kind::Orphan,
                run: format!("pid {}", agent.pid),
                task: String::new(),
                agent: title.split(" (").next().unwrap_or(title).to_owned(),
                start: *seen as u64,
                why: format!("the session that started it (pid {}) is gone", session.pid),
                members: vec![member],
                dir: None,
            }
        })
        .collect()
    }
}

/// The nearest agent session above `pid`; None below an `aeon run`, whose
/// own log tells more, and where a parent cannot be known.
fn session(s: &crate::Snapshot, pid: u32) -> Option<u32> {
    let mut at = (pid, s.processes.get(&pid)?);
    for _ in 0..64 {
        let parent = at.1.parent.filter(|p| *p != at.0)?;
        let row = s.processes.get(&parent)?;
        // A parent that started after its child took the pid of one that left.
        if row.start > at.1.start {
            return None;
        }
        at = (parent, row);
        let Some(c) = &row.command else { continue };
        if crate::recognition::is_aeon_run(&c.image, &c.argv) {
            return None;
        }
        // Node running a CLI's script stands for the CLI below it.
        let launcher = matches!(row.entry, Some(crate::Entry::Launcher(_)));
        if row.entry.is_some() && !launcher {
            return Some(parent);
        }
    }
    None
}

/// The provider a run's agent belongs to, by its name.
pub(super) fn provider(z: &Zombie, titles: &BTreeMap<&str, String>) -> String {
    if let Some(title) = titles.get(z.agent.as_str()) {
        return title.clone();
    }
    if crate::agents::metered(&z.agent) {
        return super::jobs::ROUTER.into();
    }
    // `Codex-Sol` and `Codex CLI` are Codex, `Gemini-GPT` runs in Gemini's.
    let family = |s: &str| s.split(['-', ' ']).next().map(str::to_ascii_lowercase);
    let of = |a: &crate::Agent| super::feed::process_title(*a);
    let mut known = super::jobs::NATIVE.iter().filter_map(of);
    let found = known.find(|t| family(t) == family(&z.agent));
    found.unwrap_or(super::jobs::OTHER).into()
}

/// `2 leftover`, `1 lost`: how many are in each condition.
pub(super) fn counts(zombies: &[&Zombie]) -> Vec<String> {
    let mut n = BTreeMap::<Kind, usize>::new();
    for z in zombies {
        *n.entry(z.kind).or_default() += 1;
    }
    n.iter().map(|(k, n)| format!("{n} {}", k.name())).collect()
}

/// What a row and the question call it: its task, else its run.
pub(super) fn name(z: &Zombie) -> String {
    label(if z.task.is_empty() { &z.run } else { &z.task }, 64)
}

/// What a question calls a run that goes on.
pub(super) fn called(run: &pause::Run) -> String {
    let name = if run.task.is_empty() {
        &run.id
    } else {
        &run.task
    };
    format!("{} by {}", label(name, 64), label(&run.agent, 32))
}

/// `cargo, rustc and 3 more`.
fn processes(z: &Zombie) -> String {
    let mut names: Vec<_> = z.members.iter().map(|p| label(&p.name, 24)).collect();
    names.dedup();
    let more = names.len().saturating_sub(3);
    names.truncate(3);
    let text = names.join(", ");
    match more {
        0 => text,
        n => format!("{text} and {n} more"),
    }
}

/// A row: task, agent, condition, age, and why. The memory it holds and the
/// number of its processes stand under the table's own headings, and the
/// reason on the line below.
pub(super) fn row(z: &Zombie, s: &Snapshot, indent: usize, cols: &Columns) -> Vec<String> {
    let old = (s.now.timestamp_millis() - z.start as i64) / 1000;
    let parts = [
        name(z),
        label(&z.agent, 32),
        s.condition(z).to_owned(),
        age(Some(old)),
    ];
    let mut why = z.why.clone();
    if !z.members.is_empty() {
        why.push_str(&format!(": {}", processes(z)));
    }
    let mut lines = Vec::new();
    let Some(bytes) = z.bytes() else {
        let text = format!("{}  {why}", parts.join("  "));
        panes::indented(&mut lines, &text, indent, cols.width());
        return lines;
    };
    // Its CPU, files and load are not read.
    let dash = || String::from("-");
    let count = z.members.len().to_string();
    let cells = [dash(), format!("{}MiB", bytes >> 20), dash(), dash(), count];
    let text = format!("{:indent$}{}", "", parts.join("  "));
    cols.model(&mut lines, &text, Some(&cells));
    panes::indented(&mut lines, &why, indent + 2, cols.width());
    lines
}

/// The details of a row; its processes stand in a table ([`held`]).
pub(super) fn facts(z: &Zombie) -> Vec<String> {
    vec![
        format!("{}  {}  {}", name(z), label(&z.agent, 32), z.kind.name()),
        format!("Run {}", label(&z.run, 128)),
        format!("Why {}", z.why),
    ]
}

/// The processes that these runs left, as the table of the details has them:
/// all of them together first, and behind each the run it is of where there
/// are several. Their CPU, threads and age are not read. With the panels the
/// memory is worded as they word it, else as the plain table does.
pub(super) fn held(zombies: &[&Zombie], panels: bool) -> Option<Table> {
    let memory = |bytes: u64| match panels {
        true => crate::words::gigabytes(bytes as f64),
        false => format!("{}MiB", bytes >> 20),
    };
    let row = |kind, [process, memory, pid, run]: [String; 4]| {
        let none = String::new;
        Row {
            kind,
            cells: [process, none(), none(), memory, none(), none(), pid, run],
        }
    };
    fn of<'a>(z: &&'a Zombie) -> impl Iterator<Item = (&'a Zombie, &'a Member)> + use<'a> {
        let z = *z;
        z.members.iter().map(move |p| (z, p))
    }
    let all = || zombies.iter().flat_map(of);
    let count = all().count();
    if count == 0 {
        return None;
    }
    let sum = memory(all().map(|(_, p)| p.bytes).sum());
    let together = [procs::counted(count), sum, String::new(), String::new()];
    let mut rows = vec![row(table::Kind::Sum, together)];
    rows.extend(all().map(|(z, p)| {
        let pid = p.pid.to_string();
        let cells = [label(&p.name, 64), memory(p.bytes), pid, name(z)];
        row(table::Kind::Process, cells)
    }));
    let several = zombies.len() > 1;
    let heads = match panels {
        true => ["Process", "", "", "Memory", "", "", "PID", "Run"],
        false => ["PROCESS", "", "", "RSS", "", "", "PID", "RUN"],
    };
    let heads = std::array::from_fn(|column| match column == table::PLACE && !several {
        true => "",
        false => heads[column],
    });
    Some(Table { heads, rows })
}

impl Snapshot {
    /// What its row says of a run: also that it was just stopped.
    fn condition(&self, z: &Zombie) -> &'static str {
        match self.halted(&z.run) {
            true => STOPPED,
            false => z.kind.name(),
        }
    }

    /// Whether this view ended the run just now.
    pub(super) fn halted(&self, id: &str) -> bool {
        let is = |target: &Target| matches!(target, Target::Run(run, _) if run == id);
        self.view.stopped.iter().any(is)
    }

    /// The runs without a window that go on, each with the folder of its log.
    pub(super) fn background(&self) -> impl Iterator<Item = (&pause::Run, Target)> {
        let runs = self.pauses.runs.iter().filter(|r| !self.halted(&r.id));
        runs.filter_map(|r| Some((r, Target::Run(r.id.clone(), r.background.clone()?))))
    }

    /// The run or agent a row stands for.
    pub(super) fn zombie(&self, pick: &Pick) -> Option<&Zombie> {
        match pick {
            Pick::Zombie(_, run) => self.zombies.iter().find(|z| z.run == *run),
            _ => None,
        }
    }

    /// The selected run in a condition, when there is something of it to
    /// stop.
    pub(super) fn stoppable(&self) -> Option<Stop> {
        let z = self.zombie(self.view.selected.as_ref()?)?;
        let dir = z.dir.clone().filter(|_| z.kind != Kind::Lost)?;
        Some((z.run.clone(), dir))
    }

    /// What a run holds, as the last look measured it: what comes free when
    /// it is hibernated.
    fn held(&self, target: &Target) -> String {
        let Target::Run(run, _) = target else {
            return String::new();
        };
        let Some(run) = self.living.iter().find(|r| r.run == *run) else {
            return " Its processes end.".into();
        };
        let held = crate::run::hibernate::Held::of(&run.members, 0);
        format!(
            " It holds {}; its processes end, and `aeon wake` lets it go on.",
            held.text()
        )
    }

    /// The question before a stop.
    pub(super) fn question(&self) -> Option<String> {
        let (deed, target) = self.view.confirm.as_ref()?;
        if self.view.menu.is_some() {
            let held = self.held(target);
            let (verb, long, short) = match (deed, target) {
                (Deed::Halt, Target::Tree(..)) if acts::ENDS_AT_ONCE => (
                    "Halt",
                    " It ends at once, unsaved work is lost.",
                    " Unsaved work is lost.",
                ),
                (Deed::Halt, _) => ("Halt", "", ""),
                (Deed::Hibernate, _) => ("Hibernate", held.as_str(), " Its processes end."),
                _ => (
                    "Slow",
                    " Full speed later needs CAP_SYS_NICE.",
                    " Going back needs rights.",
                ),
            };
            // The answer to give is never cut off, nor what it costs.
            let name = self.subject();
            let forms = [
                format!("{verb} {name}?{long} y/n"),
                format!("{verb} {name}?{short} y/n"),
                format!("{verb}?{short} y/n"),
            ];
            let width = panes::width(self.size);
            let fits = |t: &&String| t.chars().count() <= width;
            return Some(forms.iter().find(fits).unwrap_or(&forms[2]).clone());
        }
        let Target::Run(run, _) = target else {
            return None;
        };
        let Some(z) = self.zombies.iter().find(|z| z.run == *run) else {
            let (run, _) = self.background().find(|(r, _)| r.id == *run)?;
            return Some(format!(
                "Stop {}?  y ends it, any other key does not",
                called(run)
            ));
        };
        let what = match (z.kind, z.members.len()) {
            (Kind::Stalled, _) => format!("Stop {}?", name(z)),
            (_, 1) => format!("End 1 process of {} ({})?", name(z), processes(z)),
            (_, n) => format!("End {n} processes of {} ({})?", name(z), processes(z)),
        };
        Some(format!("{what}  y ends it, any other key does not"))
    }
}

#[cfg(test)]
#[path = "zombies_tests.rs"]
mod tests;
