// SPDX-License-Identifier: BSD-3-Clause
use super::{
    Snapshot,
    jobs::{self, Pick},
    label,
};
use crate::{Agent, agents::matches_process, run::policy};
use std::{collections::VecDeque, path::Path};

impl Snapshot {
    // Reflow on resize without re-reading action logs.
    pub(super) fn render_detail(&self, detail: &[String]) -> Vec<String> {
        let (w, h) = self.size;
        let narrow = (1..80).contains(&w) && h != 0;
        let mut rows = Vec::new();
        if let Some(id) = super::jobs::picked_tree(self) {
            if narrow {
                if let Some((agent, tree)) = self.agents.as_ref().and_then(|f| f.trees.get(&id)) {
                    rows.push(format!("{agent:?} #{}", id.pid));
                    rows.push(format!(
                        "State {}",
                        self.view.detail_state.as_deref().unwrap_or("-")
                    ));
                    let partial = tree.cpu_ticks.known < tree.members.len();
                    rows.push(match (tree.cpu_ticks.value, tree.host_share) {
                        (Some(_), Some(share)) => {
                            format!("CPU {:.1}%{}", share * 100., if partial { "*" } else { "" })
                        }
                        _ => "CPU -".into(),
                    });
                }
            } else {
                rows.extend(detail.first().cloned());
            }
            let value = super::panes::detail_context(self, id);
            let line = format!("Context {value}");
            let width = super::panes::width(self.size);
            if self.size.0 == 0 || self.size.1 == 0 || line.len() <= width {
                rows.push(line);
            } else {
                rows.push("Context".into());
                // The gauge contains only ASCII digits and punctuation.
                rows.extend(
                    value
                        .as_bytes()
                        .chunks(width)
                        .map(|part| String::from_utf8_lossy(part).into_owned()),
                );
            }
            if let Some((agent, _)) = self.agents.as_ref().and_then(|f| f.trees.get(&id)) {
                self.quota(*agent).append(&mut rows, width);
            }
            self.position(&mut rows);
            rows.extend(detail.iter().skip(1).cloned());
        } else {
            rows.extend(detail.first().cloned());
            self.position(&mut rows);
            rows.extend(detail.iter().skip(1).cloned());
        }
        if w != 0 && h != 0 {
            let mut wrapped = Vec::new();
            for row in rows {
                super::panes::wrap(&mut wrapped, &row, usize::from(w));
            }
            wrapped
        } else {
            rows
        }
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

    pub(super) fn load_detail(&mut self, logs: &Path) {
        let (Some(_), Some(pick)) = (&self.view.detail, self.view.selected.clone()) else {
            return;
        };
        self.view.detail_state = None;
        let trees = jobs::trees(self, &pick);
        let all = jobs::all(self);
        let provider = pick.provider();
        let agent = self.agents.as_ref().and_then(|frame| {
            let first = trees.first().map(|id| frame.trees[id].0);
            first.filter(|a| *a != Agent::Other)
        });
        let mut lines = Vec::new();
        match &pick {
            Pick::Job(_, id) => {
                let Some(job) = all.iter().find(|j| j.id == *id) else {
                    return;
                };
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
            _ => {
                let title = match &pick {
                    Pick::Model(_, model) => model,
                    _ => provider,
                };
                lines.push(title.to_owned());
                if matches!(pick, Pick::Provider(_)) {
                    let (balance, pace) = jobs::reading(self, provider);
                    lines.push(format!("Balance {balance}  Pace {pace}"));
                    lines.extend(jobs::reading_note(self, provider));
                    lines.extend(jobs::last_seen(self, provider));
                }
            }
        }
        if let Some(sum) = jobs::total(self, trees.iter().copied()) {
            let [cpu, rss, files, _, count] = sum.cells();
            let load = super::load::show(sum.load);
            lines.push(format!(
                "CPU {cpu}  RSS {rss}  Files {files}  {load}  Processes {count}"
            ));
        }
        if let Some(frame) = &self.agents {
            for id in &trees {
                let tree = &frame.trees[id].1;
                let shown = super::procs::members(tree, *id);
                lines.extend(shown.map(|m| {
                    let live = self.live.iter().find(|r| r.pid == m.id.pid);
                    let line = super::procs::line(self, m, *id, live);
                    line.trim_start().to_owned()
                }));
            }
        }
        if let (Pick::Job(..), Some(agent), Some(id)) = (&pick, agent, trees.first()) {
            self.runs_of(agent, *id, &mut lines);
            actions(agent, logs, &mut lines);
        }
        self.view.detail = Some(lines);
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
                    .and_then(|r| super::feed::stage(r.stage.as_deref()?, r.reason.as_deref()))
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

/// The tail of the agent's action logs, with their flags.
fn actions(agent: Agent, logs: &Path, lines: &mut Vec<String>) {
    lines.push("Actions tail / flags".into());
    let mut found = false;
    for dir in policy::log_dirs(logs).unwrap_or_default() {
        let mut tail = VecDeque::new();
        let row = policy::inspect(&dir, |event| {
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
        let Ok(Some(row)) = row else { continue };
        if !matches_process(agent, row["agent"].as_str().unwrap_or_default()) {
            continue;
        }
        found = true;
        lines.push(format!(
            "{} {} flags {}",
            label(row["run_id"].as_str().unwrap_or("-"), 40),
            label(row["state"].as_str().unwrap_or("-"), 20),
            label(&row["flags"].to_string(), 100)
        ));
        lines.extend(tail);
    }
    if !found {
        lines.push("No matching action logs".into());
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::process_fixture;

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
            let rows = snapshot.render_detail(&detail);
            assert!(
                rows.iter().all(|row| row.len() <= usize::from(width)),
                "width {width}: {rows:?}"
            );
        }
        snapshot.size = (0, 12);
        assert!(!snapshot.render_detail(&detail).is_empty());
    }

    #[test]
    fn detail_wraps_unicode_without_panicking() {
        let mut snapshot = process_fixture();
        snapshot.size = (1, 12);
        snapshot.render_detail(&["é".into()]);
    }
}
