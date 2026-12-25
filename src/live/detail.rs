// SPDX-License-Identifier: BSD-3-Clause
use super::{
    Snapshot,
    errand::Errand,
    jobs::{self, Pick},
    label,
};
use crate::{
    Agent,
    agents::matches_process,
    run::evaluate,
    store::kept::{Kept, Stamp},
};
use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime},
};

impl Snapshot {
    // Reflow on resize without re-reading action logs. `whole`: with all
    // that follows the first line.
    pub(super) fn render_detail(&self, detail: &[String], whole: bool) -> Vec<String> {
        let (w, h) = self.size;
        let narrow = (1..80).contains(&w) && h != 0;
        let mut rows = Vec::new();
        if let Some(id) = super::jobs::picked_tree(self) {
            if narrow {
                // The table of the processes has the CPU, in its own column.
                if let Some((agent, _)) = self.agents.as_ref().and_then(|f| f.trees.get(&id)) {
                    rows.push(format!("{agent:?} #{}", id.pid));
                    rows.push(format!(
                        "State {}",
                        self.view.detail_state.as_deref().unwrap_or("-")
                    ));
                }
            } else {
                rows.extend(detail.first().cloned());
            }
            rows.push(self.account());
            self.position(&mut rows);
        } else {
            rows.extend(detail.first().cloned());
            self.position(&mut rows);
        }
        let mut rows: Vec<_> = rows.into_iter().map(|row| (false, row)).collect();
        if whole {
            rows.extend(self.rest(detail));
        }
        if w != 0 && h != 0 {
            let mut wrapped = Vec::new();
            for (row, text) in rows {
                match row {
                    // A row of the table is one line: its end is cut.
                    true => wrapped.push(text),
                    false => super::panes::wrap(&mut wrapped, &text, usize::from(w)),
                }
            }
            wrapped
        } else {
            rows.into_iter().map(|(_, text)| text).collect()
        }
    }

    /// All that follows the first line of the details, with the table of the
    /// processes in its place: its lines are marked, as they are never
    /// wrapped.
    pub(super) fn rest(&self, detail: &[String]) -> Vec<(bool, String)> {
        let table = self.view.procs.table.as_ref();
        let table = table.map(|t| t.lines(super::panes::width(self.size)));
        let mut table = table.unwrap_or_default().into_iter().map(|l| (true, l));
        let at = self.view.procs.at;
        let mut rows = Vec::new();
        for (i, line) in detail.iter().enumerate().skip(1) {
            if i >= at {
                rows.extend(table.by_ref());
            }
            rows.push((false, line.clone()));
        }
        rows.extend(table);
        rows
    }

    /// What is left of the selected row's provider, and its pace.
    pub(super) fn account(&self) -> String {
        let provider = self.view.selected.as_ref().map_or("", Pick::provider);
        let (balance, pace) = jobs::reading(self, provider);
        let note = jobs::reading_note(self, provider);
        let note = note.map_or(String::new(), |note| format!("  {note}"));
        format!("Balance {balance}  Pace {pace}{note}")
    }

    /// On a short screen, which of the rows this is.
    fn position(&self, rows: &mut Vec<String>) {
        if self.size.0 == 0 || !(1..24).contains(&self.size.1) {
            return;
        }
        let picks = self.picks();
        let at = |p: &Pick| Some(p) == self.view.selected.as_ref();
        if let Some(i) = picks.iter().position(at) {
            rows.push(format!("Page {}/{}", i + 1, picks.len()));
        }
    }

    /// The open details as this look has them, and what only the logs say
    /// asked for: until that is there the last one shows, or that it is read.
    /// An agent's logs are asked for once at a time, however long that takes.
    pub(super) fn load_detail(&mut self, logs: &Path) {
        self.ask_words();
        self.ask_actions(logs);
        // Once at a time; what it prints meanwhile the next look asks for.
        if self.view.detail.is_some()
            && self.view.printing.is_none()
            && let Some(dir) = self.view.selected.as_ref().and_then(|p| self.prints_to(p))
        {
            self.view.printing = Some(dir.clone());
            self.view.wants.push(Errand::Printed(dir));
        }
    }

    fn ask_actions(&mut self, logs: &Path) {
        if let Some(agent) = self.refresh_detail()
            && !self.view.reading.contains(&agent)
        {
            self.view.reading.push(agent);
            let want = Errand::Actions(agent, logs.to_owned());
            self.view.wants.push(want);
        }
    }

    /// The log folder of the run that a row is, while the run goes on or has
    /// left something.
    fn prints_to(&self, pick: &Pick) -> Option<PathBuf> {
        let Pick::Job(_, id) = pick else {
            return self.zombie(pick)?.dir.clone();
        };
        // What runs inside a session has no output of its own.
        let pid = id.parse().ok()?;
        let own = jobs::managed(self, pid).and_then(|r| r.background.clone());
        own.or_else(|| {
            let mut runs = self.living.iter();
            let run = runs.find(|r| r.wrapper == pid || r.members.iter().any(|p| p.pid == pid));
            run.map(|r| r.dir.clone())
        })
    }

    /// What the run printed last, for its details.
    fn printed(&self, pick: &Pick, lines: &mut Vec<String>) {
        let Some(dir) = self.prints_to(pick) else {
            return;
        };
        lines.push("Output, its last lines".into());
        let known = self.view.printed.as_ref().filter(|(of, _)| *of == dir);
        let Some((_, [out, err])) = known else {
            lines.push("  reading...".into());
            return;
        };
        if out.is_empty() && err.is_empty() {
            lines.push("  nothing so far".into());
        }
        let sign = |c: char| match c.is_ascii() || self.view.unicode && super::cells::plain(c) {
            true => c,
            false => '?',
        };
        let shown = |line: &String| {
            let line: String = line.chars().take(400).map(sign).collect();
            format!("  {line}")
        };
        lines.extend(out.iter().map(shown));
        if !err.is_empty() {
            lines.push("Error output, its last lines".into());
            lines.extend(err.iter().map(shown));
        }
    }

    /// The agent whose logs belong to the details.
    pub(super) fn refresh_detail(&mut self) -> Option<Agent> {
        let (Some(detail), Some(pick)) = (&self.view.detail, self.view.selected.clone()) else {
            // No details: their rows are not kept for the next ones.
            self.view.procs.forget(None);
            return None;
        };
        // Just opened, with nothing read yet: also not for the same ones.
        if detail.is_empty() {
            self.view.procs.forget(None);
        }
        self.view.detail_state = None;
        let now = jobs::Now::of(self);
        let trees = now.trees(self, &pick);
        let all = &now.jobs;
        let provider = pick.provider();
        let agent = self.agents.as_ref().and_then(|frame| {
            let first = trees.first().map(|id| frame.trees[id].0);
            first.filter(|a| *a != Agent::Other)
        });
        let mut lines = Vec::new();
        // The processes that a run left behind: no tree here has them.
        let mut left = None;
        let panels = self.board().is_some();
        match &pick {
            Pick::Record(p, id) => lines.extend(self.record_facts(p, id)),
            Pick::Job(_, id) => {
                let job = all.iter().find(|j| j.id == *id)?;
                lines.push(match (agent, trees.first()) {
                    (Some(agent), Some(tree)) => {
                        format!("{agent:?} #{} | Runs by agent", tree.pid)
                    }
                    _ => {
                        let name = job.quoted().unwrap_or_default();
                        format!("{} {name}", job.kind().0)
                    }
                });
                lines.extend(super::runs::facts(job, &self.run_lines));
                if job.inside() {
                    let host = job.pid().unwrap_or_default();
                    let session = all.iter().find(|j| j.id == host.to_string());
                    let name = session.and_then(|s| s.quoted()).unwrap_or_default();
                    lines.push(format!("Session #{host}  {name}"));
                }
            }
            Pick::Zombies(_) => {
                let title =
                    |z: &&crate::run::condition::Zombie| jobs::zombie_provider(self, z) == provider;
                let mine: Vec<_> = self.zombies.iter().filter(title).collect();
                lines.push(super::zombies::counts(&mine).join("  "));
                left = super::zombies::held(&mine, panels);
                lines.extend(mine.into_iter().flat_map(super::zombies::facts));
            }
            Pick::Zombie(..) => {
                let z = self.zombie(&pick)?;
                left = super::zombies::held(&[z], panels);
                lines.extend(super::zombies::facts(z));
            }
            _ => {
                let title = match &pick {
                    Pick::Model(_, model, _) => model,
                    _ => provider,
                };
                lines.push(title.to_owned());
                if matches!(pick, Pick::Provider(_)) {
                    let (balance, pace) = jobs::reading(self, provider);
                    lines.push(format!("Balance {balance}  Pace {pace}"));
                    let account = super::accounts::nickname(provider);
                    lines.extend(account.map(|own| format!("Account {own}")));
                    let target = jobs::usage(self, provider).and_then(|u| u.target.as_ref());
                    lines.extend(target.map(|t| format!("Target {}", t.say(self.now))));
                    lines.extend(jobs::reading_note(self, provider));
                    lines.extend(jobs::last_seen(self, provider));
                    lines.extend(self.ended_list(provider));
                }
            }
        }
        // CPU, memory and the number of processes have columns in the table
        // of the processes, whose first row is their sum.
        let mut shown = std::mem::take(&mut self.view.procs);
        match jobs::total(self, trees.iter().copied()) {
            Some(sum) => {
                let files = &sum.cells()[2];
                let load = super::load::show(sum.load);
                lines.push(format!("Files {files}  {load}"));
                shown.fill(self, &pick, &trees, &sum);
            }
            // Nothing of it runs: what a run left behind has no order to
            // keep and no row to open.
            None => shown.forget(left),
        }
        shown.at = lines.len();
        self.view.procs = shown;
        self.printed(&pick, &mut lines);
        let mut logged = None;
        if let (Pick::Job(..), Some(agent), Some(id)) = (&pick, agent, trees.first()) {
            self.runs_of(agent, *id, &mut lines);
            lines.push("Actions tail / flags".into());
            match &self.view.tail {
                Some((of, tail)) if *of == agent => lines.extend(tail.iter().cloned()),
                _ => lines.push("reading...".into()),
            }
            logged = Some(agent);
        }
        self.view.detail = Some(lines);
        logged
    }

    /// The agent's live runs; the selected one's state is the detail's.
    fn runs_of(&mut self, agent: Agent, id: crate::Lifetime, lines: &mut Vec<String>) {
        let heads = lines.len();
        let tree = self.agents.as_ref().map(|f| &f.trees[&id].1);
        let members = tree.iter().flat_map(|t| &t.members).map(|m| m.pid);
        let pids: Vec<_> = std::iter::once(id.pid).chain(members).collect();
        for row in &self.live {
            let linked = pids.contains(&row.pid);
            if linked || matches_process(agent, &row.agent) {
                let reported = row.task.as_deref().and_then(|t| self.reported.get(t));
                let state = reported
                    .and_then(|r| super::feed::stage(r.stage.as_deref()?))
                    .unwrap_or("active");
                if linked {
                    self.view.detail_state = Some(label(state, 24));
                }
                lines.push(format!(
                    "{} {} {}",
                    row.pid,
                    label(row.task.as_deref().unwrap_or("-"), 16),
                    label(state, 24)
                ));
            }
        }
        if lines.len() == heads {
            lines.push("No recorded runs".into());
        }
    }
}

/// A run's agent, and the end of its action log with its flags.
type Tail = Option<(String, Vec<String>)>;

/// The state of a run can change this long after its log did, by the clock.
const SETTLES: Duration = Duration::from_secs(24 * 3600);

/// The tail of the agent's action logs, with their flags. What a log said is
/// kept until a file of its run changes.
pub(super) fn actions(agent: Agent, logs: &Path) -> Vec<String> {
    static KEPT: Mutex<BTreeMap<PathBuf, Kept<Tail>>> = Mutex::new(BTreeMap::new());
    let dirs = evaluate::dirs_with(logs, evaluate::LOG, |_, _| Ok(()));
    let dirs = dirs.unwrap_or_default();
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    kept.retain(|dir, _| !dir.starts_with(logs) || dirs.contains(dir));
    let mut lines = Vec::new();
    for dir in dirs {
        let files = ["actions.jsonl", "ledger.jsonl", "stdout.log", "stderr.log"];
        let files = files.map(|name| dir.join(name));
        let stamp = Stamp::of(files.clone());
        let written = files[0].metadata().and_then(|m| m.modified());
        let settled = written.is_ok_and(|t| t.elapsed().is_ok_and(|old| old > SETTLES));
        let minute = || SystemTime::UNIX_EPOCH.elapsed().map(|t| t.as_secs() / 60);
        let with = match settled {
            true => String::new(),
            false => format!("{:?}", minute().ok()),
        };
        let tail = kept.entry(dir.clone()).or_default();
        if let Some((name, tail)) = tail.get(stamp, with, || tail_of(&dir))
            && matches_process(agent, name)
        {
            lines.extend_from_slice(tail);
        }
    }
    if lines.is_empty() {
        lines.push("No matching action logs".into());
    }
    lines
}

fn tail_of(dir: &Path) -> Tail {
    let mut tail = VecDeque::new();
    let row = evaluate::inspect(dir, |event| {
        let kind = event["type"].as_str().unwrap_or_default();
        if kind == "start" {
            tail.clear();
        }
        if tail.len() == 5 {
            tail.pop_front();
        }
        tail.push_back(format!(
            "  {} {} {}",
            label(event["ts"].as_str().unwrap_or("-"), 24),
            label(kind, 24),
            label(event["op"].as_str().unwrap_or(""), 16)
        ));
    });
    let row = row.ok()??;
    tail.push_front(format!(
        "{} {} flags {}",
        label(row["run_id"].as_str().unwrap_or("-"), 40),
        label(row["state"].as_str().unwrap_or("-"), 20),
        label(&row["flags"].to_string(), 100)
    ));
    let agent = row["agent"].as_str().unwrap_or_default().to_owned();
    Some((agent, tail.into()))
}

#[cfg(test)]
mod tests {
    use super::super::tests::process_fixture;
    use super::*;

    #[test]
    fn an_agents_logs_are_asked_for_once_at_a_time() {
        let mut s = process_fixture();
        s.reconcile();
        let logs = Path::new("logs");
        s.handle(b'j', logs);
        s.view.detail = Some(vec![]);
        let asked = |s: &mut Snapshot| {
            s.load_detail(logs);
            s.errands().len()
        };
        assert_eq!([asked(&mut s), asked(&mut s), asked(&mut s)], [1, 0, 0]);
        let done = |lines| super::super::errand::Done::Actions(Agent::Codex, lines);
        s.done(done(vec!["one".into()]), std::time::Instant::now());
        assert_eq!([asked(&mut s), asked(&mut s)], [1, 0]);
    }

    #[test]
    fn a_log_is_read_again_only_when_it_changed() {
        let logs = crate::scratch::test_dir("detail-logs");
        let dir = logs.join("run");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("actions.jsonl");
        let old = SystemTime::now() - 2 * SETTLES;
        let write = |kind: &str| {
            let start = r#"{"schema":1,"type":"start","run_id":"r","agent":"Codex"}"#;
            let more = format!(r#"{{"schema":1,"type":"{kind}","run_id":"r"}}"#);
            std::fs::write(&path, format!("{start}\n{more}\n")).unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(old).unwrap();
        };
        let says = |kind: &str| actions(Agent::Codex, &logs).join("\n").contains(kind);
        write("first");
        assert!(says("first"));
        // Of the same size and time: it is not opened.
        write("other");
        assert!(says("first"));
        write("longer than before");
        assert!(says("longer than before"));
        assert_eq!(
            actions(Agent::Grok, &logs),
            ["No matching action logs".to_owned()]
        );
    }

    #[test]
    fn detail_rows_fit_narrow_and_wide_widths() {
        let mut snapshot = process_fixture();
        snapshot.reconcile();
        let detail = vec![
            "Heading for a selected process".into(),
            "A longer detail row".into(),
        ];
        for width in [1, 2, 16, 80, 120] {
            snapshot.size = (width, 12);
            let rows = snapshot.render_detail(&detail, true);
            assert!(
                rows.iter().all(|row| row.len() <= usize::from(width)),
                "width {width}: {rows:?}"
            );
        }
        snapshot.size = (0, 12);
        assert!(!snapshot.render_detail(&detail, true).is_empty());
    }

    #[test]
    fn detail_wraps_unicode_without_panicking() {
        let mut snapshot = process_fixture();
        snapshot.size = (1, 12);
        snapshot.render_detail(&["é".into()], true);
    }
}
