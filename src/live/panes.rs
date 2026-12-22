// SPDX-License-Identifier: BSD-3-Clause
use super::Snapshot;
use super::keys::Sort;
use crate::{Lifetime, Metric, Tree};
use std::collections::BTreeMap;

fn metric<T>(m: &Metric<T>, total: usize, show: impl FnOnce(&T) -> String) -> String {
    match &m.value {
        None => "-".into(),
        Some(v) if m.known < total => format!("{}*", show(v)),
        Some(v) => show(v),
    }
}

// A partial sample can establish a positive lower bound, never an empty tree.
fn count(value: Option<u128>, complete: bool) -> String {
    match value {
        None => "-".into(),
        Some(n) if complete => n.to_string(),
        Some(0) => "-".into(),
        Some(n) => format!("{n}*"),
    }
}

fn connections(frame: &crate::Frame, tree: &crate::Tree) -> String {
    let peers = tree.sockets.value.as_ref().map(|indices| {
        indices
            .iter()
            .filter(|&&i| frame.sockets[i].row.remote.is_some())
            .count() as u128
    });
    count(peers, tree.sockets.known == tree.members.len())
}

// Never attribute the newest session on disk to every process of the same agent:
// only a session id the run's events name, for a live Codex tree, is read.
pub(super) type SessionContext = BTreeMap<u32, Option<(u64, u64)>>;

pub(super) fn session_context(
    live: &[crate::instances::LiveRow],
    reported: &BTreeMap<String, super::feed::Reported>,
    frame: Option<&crate::Frame>,
    home: &std::path::Path,
) -> SessionContext {
    let Some(frame) = frame else {
        return BTreeMap::new();
    };
    let links: Vec<_> = live
        .iter()
        .filter_map(|row| {
            let session = reported.get(row.task.as_deref()?)?.session_id.as_deref()?;
            frame
                .trees
                .iter()
                .any(|(&root, (agent, _))| root.pid == row.pid && *agent == crate::Agent::Codex)
                .then_some((row.pid, session))
        })
        .collect();
    if links.is_empty() {
        return BTreeMap::new();
    }
    let ids: Vec<_> = links.iter().map(|&(_, session)| session).collect();
    let readings = crate::sessions::Codex::contexts(home, &ids);
    links
        .into_iter()
        .filter_map(|(pid, session)| Some((pid, *readings.get(session)?)))
        .collect()
}

fn contexts(s: &Snapshot) -> BTreeMap<u32, (u64, u64)> {
    s.live
        .iter()
        .filter_map(|row| {
            let reported = row.task.as_deref().and_then(|t| s.reported.get(t));
            let (used, window) = match s.session_context.get(&row.pid) {
                Some(reading) => (*reading)?,
                None => reported?.context?,
            };
            (window > 0 && used <= window).then_some((row.pid, (used, window)))
        })
        .collect()
}

fn gauge(reading: Option<(u64, u64)>) -> String {
    reading.map_or_else(
        || "n/a".into(),
        |(used, window)| {
            format!(
                "{used}/{window} {}%",
                u128::from(used) * 100 / u128::from(window)
            )
        },
    )
}

pub(super) fn detail_context(s: &Snapshot, id: Lifetime) -> String {
    gauge(contexts(s).get(&id.pid).copied())
}

/// The one line for every process of a provider's desktop app: count, CPU
/// and RSS summed. The processes themselves are in the detail.
pub(super) fn app_line(s: &Snapshot, provider: &str) -> Option<String> {
    let mut sum = Resources::default();
    let mut agent = None;
    for (id, (a, tree)) in &s.agents.as_ref()?.trees {
        if super::feed::process_title(*a) == Some(provider) && super::procs::app_tree(tree, *id) {
            sum.add(tree, None);
            agent = Some(*a);
        }
    }
    let [cpu, rss, ..] = sum.cells();
    let (name, count) = (super::procs::app_name(agent?), sum.members);
    let es = if count == 1 { "" } else { "es" };
    Some(format!("{name}  {count} process{es}  cpu {cpu}  rss {rss}"))
}

/// The ids in the order the view sorts by.
pub(super) fn sorted(s: &Snapshot, mut ids: Vec<Lifetime>) -> Vec<Lifetime> {
    let Some(frame) = &s.agents else {
        return vec![];
    };
    let view = &s.view;
    if s.size.0 == 0 || s.size.1 == 0 {
        return ids;
    }
    let ctx = contexts(s);
    let occupancy = |id: Lifetime| ctx.get(&id.pid).copied();
    ids.sort_by(|&a, &b| {
        let x = &frame.trees[&a].1;
        let y = &frame.trees[&b].1;
        match view.sort {
            Sort::Cpu => y
                .host_share
                .partial_cmp(&x.host_share)
                .unwrap_or(std::cmp::Ordering::Equal),
            Sort::Memory => y.resident_bytes.value.cmp(&x.resident_bytes.value),
            Sort::Context => match (occupancy(a), occupancy(b)) {
                (Some((u, w)), Some((v, z))) => {
                    (v as u128 * w as u128).cmp(&(u as u128 * z as u128))
                }
                (a, b) => b.cmp(&a),
            },
        }
    });
    ids
}

pub(super) fn width((w, h): (u16, u16)) -> usize {
    if w == 0 || h == 0 {
        usize::MAX
    } else {
        usize::from(w.saturating_sub(1)).max(1)
    }
}

pub(super) fn wrap(lines: &mut Vec<String>, mut rest: &str, width: usize) {
    let width = width.max(1);
    while let Some((boundary, _)) = rest.char_indices().nth(width) {
        let cut = rest[..boundary]
            .rfind(' ')
            .filter(|&i| i > 0)
            .unwrap_or(boundary);
        lines.push(rest[..cut].trim_end().to_owned());
        rest = rest[cut..].trim_start();
    }
    lines.push(rest.to_owned());
}

/// `text` from column `indent`, continued on further lines two cells deeper.
pub(super) fn indented(lines: &mut Vec<String>, text: &str, indent: usize, width: usize) {
    if indent + text.chars().count() <= width {
        lines.push(format!("{:indent$}{text}", ""));
        return;
    }
    // Too narrow for an indent at all.
    let (first, rest) = match width > indent + 12 {
        true => (indent, indent + 2),
        false => (0, 0),
    };
    let mut parts = Vec::new();
    wrap(&mut parts, text, width.saturating_sub(rest));
    for (i, part) in parts.iter().enumerate() {
        let at = if i == 0 { first } else { rest };
        lines.push(format!("{:at$}{part}", ""));
    }
}

pub(super) fn detail(s: &Snapshot, detail: &[String]) -> Vec<String> {
    let (Some(frame), Some(id)) = (&s.agents, super::jobs::picked_tree(s)) else {
        return s.render_detail(detail);
    };
    let Some((agent, tree)) = frame.trees.get(&id) else {
        return s.render_detail(detail);
    };
    let width = width(s.size);
    // Keep the three readings accessible even when the normal detail
    // header and per-window reset times would fill the entire screen.
    let mut rows = if (1..6).contains(&s.rows()) && s.size.0 != 0 {
        vec![
            format!("{agent:?} #{}", id.pid),
            format!("Context {}", detail_context(s, id)),
            s.quota(*agent).summary(width),
        ]
    } else {
        s.render_detail(&detail[..detail.len().min(1)])
    };
    let net = count(
        tree.sockets.value.as_ref().map(|v| v.len() as u128),
        tree.sockets.known == tree.members.len(),
    );
    // Give run history priority over an unavailable network reading.
    let history = detail.iter().skip(1).cloned();
    if net == "-" && frame.sockets.is_empty() {
        rows.extend(history);
        wrap(&mut rows, "Net - sockets", width);
        return rows;
    }
    wrap(&mut rows, &format!("Net {net} sockets"), width);
    if !frame.sockets.is_empty() {
        let conn = connections(frame, tree);
        wrap(
            &mut rows,
            &format!("Conn {conn}  In - B/s  Out - B/s"),
            width,
        );
    }
    rows.extend(history);
    rows
}

#[derive(Default)]
pub(super) struct Resources {
    pub members: usize,
    cpu: Metric<f64>,
    rss: Metric<u128>,
    files: Metric<u128>,
    pub load: Option<[f64; 3]>,
}

/// CPU, RSS and files, then the one-minute load and the process count.
pub(super) type Cells = [String; 5];

impl Resources {
    pub fn add(&mut self, tree: &Tree, load: Option<[f64; 3]>) {
        self.members += tree.members.len();
        if let Some(share) = tree.host_share {
            *self.cpu.value.get_or_insert(0.) += share;
            self.cpu.known += tree.cpu_ticks.known;
        }
        for (sum, value) in [
            (&mut self.rss, &tree.resident_bytes),
            (&mut self.files, &tree.open_resources),
        ] {
            if let Some(n) = value.value {
                *sum.value.get_or_insert(0) += n;
                sum.known += value.known;
            }
        }
        if let Some(load) = load {
            let sum = self.load.get_or_insert_default();
            for (a, b) in sum.iter_mut().zip(load) {
                *a += b;
            }
        }
    }

    pub fn cells(&self) -> Cells {
        [
            metric(&self.cpu, self.members, |v| format!("{:.1}%", 100. * v)),
            metric(&self.rss, self.members, |v| format!("{}MiB", v / (1 << 20))),
            // A partial lower bound cannot be presented as an exact file count.
            match self.files.value {
                Some(n) if self.files.known == self.members => n.to_string(),
                _ => "-".into(),
            },
            self.load.map_or("-".into(), |l| format!("{:.2}", l[0])),
            self.members.to_string(),
        ]
    }
}

const HEADS: [&str; 5] = ["CPU", "RSS", "FILES", "LOAD", "PROCS"];

// Model labels can use the two empty cells beneath BALANCE and PACE.
// On narrow terminals put the numeric columns on their own line as a unit,
// and leave load and process count to the detail.
pub(super) struct Columns {
    width: usize,
    name: usize,
    balance: usize,
    metrics: Vec<usize>,
    gap: &'static str,
}

impl Columns {
    pub fn new<'a>(width: usize, balances: impl Iterator<Item = &'a str>, cells: &[Cells]) -> Self {
        let shown = if width >= 79 { 5 } else { 3 };
        let mut metrics = [6, 8, 5, 5, 5][..shown].to_vec();
        for values in cells {
            for (size, value) in metrics.iter_mut().zip(values) {
                *size = (*size).max(value.len());
            }
        }
        let balance = balances.map(str::len).max().unwrap_or(0).max(7);
        let gap = if width >= 70 { "  " } else { " " };
        let fixed = balance + 7 + metrics.iter().sum::<usize>() + (2 + shown - 1) * gap.len();
        Self {
            width,
            name: width.saturating_sub(fixed + gap.len()).clamp(20, 26),
            balance,
            metrics,
            gap,
        }
    }

    pub fn head(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let names = HEADS.map(String::from);
        self.provider(
            &mut lines,
            "AGENT PROVIDER",
            "BALANCE",
            "PACE",
            Some(&names),
        );
        lines
    }

    pub fn provider(
        &self,
        lines: &mut Vec<String>,
        name: &str,
        balance: &str,
        pace: &str,
        cells: Option<&Cells>,
    ) {
        let (width, n, b, gap) = (self.width, self.name, self.balance, self.gap);
        let figures = format!("{balance:>b$}{gap}{pace:>7}");
        // A name may use up the gap but for one cell.
        let pad = (n + gap.len()).max(name.chars().count() + 1);
        let left = if pad + figures.len() <= width {
            format!("{name:<pad$}{figures}")
        } else {
            lines.push(name.into());
            wrap(lines, figures.trim(), width);
            lines.pop().unwrap_or_default()
        };
        self.model(lines, &left, cells);
    }

    pub fn model(&self, lines: &mut Vec<String>, name: &str, cells: Option<&Cells>) {
        let (width, gap) = (self.width, self.gap);
        let text = name.trim_start();
        let indent = name.len() - text.len();
        let Some(cells) = cells else {
            return indented(lines, text, indent, width);
        };
        let figures = cells
            .iter()
            .zip(&self.metrics)
            .map(|(value, &size)| format!("{value:>size$}"))
            .collect::<Vec<_>>()
            .join(gap);
        let left = self.name + self.balance + 7 + 2 * gap.len();
        let fits = left + gap.len() + figures.len() <= width;
        if name.chars().count() <= left && fits {
            lines.push(format!("{name:<left$}{gap}{figures}"));
            return;
        }
        indented(lines, text, indent, width);
        if fits {
            lines.push(format!("{:left$}{gap}{figures}", ""));
        } else {
            wrap(lines, &figures, width);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        render,
        tests::{job, process_fixture},
    };
    use std::path::Path;

    #[test]
    fn load_is_a_column_and_all_three_averages_are_in_the_detail() {
        let mut s = process_fixture();
        s.load.insert(7, [0.42, 0.31, 0.18]);
        s.size = (0, 0);
        let frame = render(&s).0;
        let row = |name: &str| frame.lines().find(|l| l.starts_with(name)).unwrap();
        assert!(row("Codex (OpenAI)").ends_with("   0.42      1"), "{frame}");
        assert!(row("Grok").ends_with("      -      1"), "{frame}");
        assert!(!frame.contains("0.31"), "{frame}");
        s.view.selected = Some(job("Codex (OpenAI)", "7"));
        s.view.detail = Some(vec![]);
        s.load_detail(Path::new("tests/fixtures/top"));
        let detail = render(&s).0;
        assert!(detail.contains("load 0.42 0.31 0.18"), "{detail}");
    }

    #[test]
    fn agent_network_distinguishes_peers_listeners_and_missing_readings() {
        let mut s = process_fixture();
        let frame = s.agents.as_mut().unwrap();
        let (&root, (_, tree)) = frame.trees.first_key_value().unwrap();
        assert_eq!(root.pid, 7);
        let owners: std::collections::BTreeSet<_> = tree.members.iter().copied().collect();
        for remote in [Some("192.0.2.1:443".parse().unwrap()), None] {
            frame.sockets.push(crate::Socket {
                row: crate::SocketRow {
                    id: None,
                    protocol: crate::Protocol::Tcp,
                    local: "192.0.2.2:5000".parse().unwrap(),
                    remote,
                    state: None,
                },
                owners: owners.clone(),
                shared_across_roots: false,
            });
        }
        frame.trees.get_mut(&root).unwrap().1.sockets.value = Some([0, 1].into());
        s.reconcile();
        s.view.selected = Some(job("Codex (OpenAI)", "7"));
        for size in [(120, 40), (80, 24), (0, 0)] {
            s.size = size;
            assert!(!render(&s).0.contains("Conn "));
            s.view.detail = Some(vec![]);
            let detail = render(&s).0;
            assert!(
                detail.contains("Net 2 sockets") && detail.contains("Conn 1  In - B/s  Out - B/s"),
                "{detail}"
            );
            s.view.detail = None;
        }
        s.view.detail = Some(vec![]);
        s.agents.as_mut().unwrap().sockets[0].row.remote = None;
        assert!(render(&s).0.contains("Conn 0"));
        s.agents
            .as_mut()
            .unwrap()
            .trees
            .get_mut(&root)
            .unwrap()
            .1
            .sockets
            .known = 0;
        assert!(render(&s).0.contains("Conn -"));
    }

    #[test]
    fn partial_tree_cannot_report_zero_open_resources_or_sockets() {
        let mut s = process_fixture();
        s.reconcile();
        s.view.selected = Some(job("Codex (OpenAI)", "7"));
        let (_, (_, tree)) = s.agents.as_mut().unwrap().trees.iter_mut().next().unwrap();
        tree.open_resources.known = 0;
        tree.sockets.known = 0;
        tree.open_resources.value = Some(0);
        s.size = (120, 40);
        assert!(
            render(&s)
                .0
                .lines()
                .find(|l| l.contains("64MiB"))
                .unwrap()
                .contains("64MiB      -  ")
        );
        s.view.detail = Some(vec![]);
        assert!(render(&s).0.contains("Net - sockets"));
    }

    #[test]
    fn latest_session_gauge_ignores_totals_and_stale_windows() {
        let mut s = process_fixture();
        s.reconcile();
        s.view.selected = Some(job("Codex (OpenAI)", "7"));
        s.view.detail = Some(vec![]);
        let home = Path::new("tests/fixtures/live-context");
        for (session, expected) in [
            ("compact", "Context 45/200 22%"),
            ("unknown", "Context n/a"),
        ] {
            s.reported.get_mut("Ta").unwrap().session_id = Some(session.into());
            s.session_context =
                super::session_context(&s.live, &s.reported, s.agents.as_ref(), home);
            s.load_detail(home);
            for size in [(80, 24), (120, 40)] {
                s.size = size;
                assert!(render(&s).0.contains(expected));
            }
        }
    }

    #[test]
    fn context_gauge_tracks_lifetime_and_fits_short_rows() {
        let mut s = process_fixture();
        s.reconcile();
        s.view.selected = Some(job("Codex (OpenAI)", "7"));
        s.size = (32, 12);
        s.view.detail = Some(vec![]);
        s.reported.get_mut("Ta").unwrap().context = Some((100000, 200000));
        let frame = render(&s).0;
        assert!(frame.contains("100000/200000 50%"), "{frame}");
        s.view.selected = Some(job("Grok (xAI)", "8"));
        assert!(render(&s).0.contains("Context n/a"));
    }

    #[test]
    fn context_detail_reloads_without_guessing_window() {
        let mut s = process_fixture();
        s.reconcile();
        s.view.selected = Some(job("Codex (OpenAI)", "7"));
        s.size = (80, 24);
        s.view.detail = Some(vec![]);
        let logs = Path::new("tests/fixtures/top");
        s.load_detail(logs);
        s.resize((16, 12));
        assert!(render(&s).0.contains("23/100 23%"));
        s.reported.get_mut("Ta").unwrap().context = Some((23, 0));
        s.load_detail(logs);
        assert!(render(&s).0.contains("Context n/a"));
    }
}
