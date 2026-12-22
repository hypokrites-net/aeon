// SPDX-License-Identifier: BSD-3-Clause
//! Monochrome live view. The caller supplies decoded keys, dimensions and
//! immutable reducer frames. Only printable ASCII and the missing-value
//! dash reach the screen, each occupying one cell.
use crate::{Frame, Lifetime, Metric, Protocol, Tree};

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Layout {
    /// Every pane at once (80 columns and wider).
    Wide,
    /// One pane per screen (40 to 79 columns).
    Tabs,
    /// A plain agent list (below 40 columns).
    List,
}

impl Layout {
    pub fn at(width: usize, height: usize) -> Self {
        if width >= 80 && height >= 14 {
            Self::Wide
        } else if width >= 40 && height >= 5 {
            Self::Tabs
        } else {
            Self::List
        }
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy, Default)]
pub enum Pane {
    #[default]
    Agents,
    Cpu,
    Memory,
    Network,
    Fds,
    Lines,
    Context,
}

// Tab order; the wide layout also places each row's panes in this order.
const PANES: [Pane; 7] = [
    Pane::Agents,
    Pane::Cpu,
    Pane::Memory,
    Pane::Network,
    Pane::Fds,
    Pane::Lines,
    Pane::Context,
];

impl Pane {
    fn name(self) -> &'static str {
        match self {
            Self::Agents => "Agents",
            Self::Cpu => "CPU",
            Self::Memory => "Memory",
            Self::Network => "Network",
            Self::Fds => "FDs",
            Self::Lines => "Lines",
            Self::Context => "Context",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Key {
    Tab,
    Up,
    Down,
    Left,
    Right,
    Enter,
    Esc,
    Backspace,
    Char(char),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Redraw,
    RequestDeep,
    Quit,
}

#[derive(Default, Debug)]
enum Sort {
    #[default]
    Pid,
    Cpu,
    Rss,
}

#[derive(Default)]
pub struct View {
    focus: Pane,
    selected: Option<Lifetime>,
    sort: Sort,
    filter: String,
    editing: bool,
    expanded: bool,
    line: usize,
    column: usize,
}

pub struct Screen {
    pub layout: Layout,
    pub rows: Vec<String>,
}

// All content has already been restricted to single-cell glyphs.
fn put(row: &mut String, width: usize, text: &str, offset: usize) {
    let start = row.chars().count();
    row.extend(text.chars().skip(offset).take(width));
    row.extend(std::iter::repeat_n(
        ' ',
        start + width - row.chars().count(),
    ));
}

fn label(frame: &Frame, id: Lifetime) -> String {
    format!("{:?} #{}", frame.trees[&id].0, id.pid)
}

fn value<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map_or_else(|| "—".into(), |n| n.to_string())
}

fn covered(text: String, known: usize, total: usize) -> String {
    if known < total {
        format!("{text} [{known}/{total}]")
    } else {
        text
    }
}

fn count(metric: &Metric<u128>, tree: &Tree) -> String {
    covered(value(metric.value), metric.known, tree.members.len())
}

fn percent(f: Option<f64>) -> String {
    value(f.map(|n| format!("{:.1}%", n * 100.)))
}

fn share(t: &Tree) -> String {
    covered(percent(t.host_share), t.cpu_ticks.known, t.members.len())
}

fn state(raw: Option<&str>) -> String {
    let Some(s) = raw.filter(|s| !s.is_empty()) else {
        return "—".into();
    };
    if s.len() > 64 || !s.bytes().all(|b| b.is_ascii_graphic() || b == b' ') {
        return "—".into();
    }
    s.into()
}

impl View {
    pub fn focus(&self) -> Pane {
        self.focus
    }
    pub fn selected(&self) -> Option<Lifetime> {
        self.selected
    }

    fn agents(&mut self, frame: &Frame) -> Vec<Lifetime> {
        let mut ids: Vec<_> = frame
            .trees
            .keys()
            .copied()
            .filter(|&id| {
                self.filter.is_empty()
                    || label(frame, id).to_ascii_lowercase().contains(&self.filter)
            })
            .collect();
        // Stable ties retain lifetime order. Missing values sort last.
        match self.sort {
            Sort::Pid => (),
            Sort::Cpu => ids.sort_by(|a, b| {
                frame.trees[b]
                    .1
                    .host_share
                    .partial_cmp(&frame.trees[a].1.host_share)
                    .unwrap_or(std::cmp::Ordering::Equal)
            }),
            Sort::Rss => {
                ids.sort_by_key(|id| std::cmp::Reverse(frame.trees[id].1.resident_bytes.value))
            }
        }
        if !self.selected.is_some_and(|id| ids.contains(&id)) {
            self.selected = ids.first().copied();
            self.expanded = false;
            self.reset_scroll();
        }
        ids
    }

    fn reset_scroll(&mut self) {
        self.line = 0;
        self.column = 0;
    }

    /// Up/down stop at either end. Left/right pan clipped columns.
    pub fn key(&mut self, frame: &Frame, key: Key) -> Action {
        if self.editing {
            match key {
                Key::Enter => self.editing = false,
                Key::Esc => {
                    self.editing = false;
                    self.filter.clear();
                }
                Key::Backspace => {
                    self.filter.pop();
                }
                Key::Char(c) if (c.is_ascii_graphic() || c == ' ') && self.filter.len() < 64 => {
                    self.filter.push(c.to_ascii_lowercase())
                }
                _ => (),
            }
            self.agents(frame);
            return Action::Redraw;
        }
        let ids = self.agents(frame);
        match key {
            Key::Tab => self.step(1),
            Key::Left | Key::Right if !self.expanded => self.step(if matches!(key, Key::Left) {
                PANES.len() - 1
            } else {
                1
            }),
            Key::Up | Key::Down if self.focus == Pane::Agents && !self.expanded => {
                if let Some(i) = ids.iter().position(|id| Some(*id) == self.selected) {
                    let next = if matches!(key, Key::Up) {
                        i.saturating_sub(1)
                    } else {
                        (i + 1).min(ids.len() - 1)
                    };
                    self.selected = Some(ids[next]);
                }
            }
            Key::Up => self.line = self.line.saturating_sub(1),
            Key::Down => {
                self.line =
                    (self.line + 1).min(self.details(frame, self.focus).len().saturating_sub(1))
            }
            Key::Left => self.column = self.column.saturating_sub(1),
            Key::Right => self.column = self.column.saturating_add(1),
            Key::Char('s') => {
                self.sort = match self.sort {
                    Sort::Pid => Sort::Cpu,
                    Sort::Cpu => Sort::Rss,
                    Sort::Rss => Sort::Pid,
                }
            }
            Key::Char('/') => {
                self.editing = true;
                self.focus = Pane::Agents;
                self.expanded = false;
                self.reset_scroll();
            }
            Key::Enter if self.focus != Pane::Agents || self.selected.is_some() => {
                self.expanded = true;
                self.reset_scroll();
            }
            Key::Esc => {
                if self.expanded {
                    self.expanded = false;
                } else if self.focus != Pane::Agents {
                    self.focus = Pane::Agents;
                } else {
                    self.filter.clear();
                    self.agents(frame);
                }
                self.reset_scroll();
            }
            Key::Char('d') => return Action::RequestDeep,
            Key::Char('q') => return Action::Quit,
            _ => (),
        }
        Action::Redraw
    }

    fn step(&mut self, by: usize) {
        let i = PANES.iter().position(|p| *p == self.focus).unwrap();
        self.focus = PANES[(i + by) % PANES.len()];
        self.expanded = false;
        self.reset_scroll();
    }

    fn details(&self, frame: &Frame, pane: Pane) -> Vec<String> {
        let tree = self.selected.map(|id| &frame.trees[&id].1);
        let mut rows = Vec::new();
        if pane == Pane::Cpu {
            rows.push(format!("host {}", percent(frame.host_busy)));
        }
        let Some(t) = tree else {
            rows.push("—".into());
            return rows;
        };
        let n = t.members.len();
        match pane {
            Pane::Agents => {
                rows.push(format!("Tree {n} members   Evidence —   History —"));
                rows.push(format!(
                    "Coverage CPU {}/{n} RSS {}/{n} open {}/{n} sockets {}/{n}",
                    t.cpu_ticks.known,
                    t.resident_bytes.known,
                    t.open_resources.known,
                    t.sockets.known
                ));
                rows.extend(
                    t.members
                        .iter()
                        .map(|m| format!("PID {} start {}", m.pid, m.start)),
                );
            }
            Pane::Cpu => rows.push(format!(
                "tree {} cores {}",
                share(t),
                value(t.cores.map(|c| format!("{c:.2}")))
            )),
            Pane::Memory => rows.push(format!("rss {} B", count(&t.resident_bytes, t))),
            Pane::Fds => rows.extend([
                format!("open {}", count(&t.open_resources, t)),
                "writes —".into(),
            ]),
            Pane::Lines => rows.extend(["tree —   branch —".into(), "landed today —".into()]),
            Pane::Context => rows.extend(["context —".into(), "in —   out —".into()]),
            Pane::Network => {
                let sockets = t.sockets.value.as_ref();
                let total = sockets
                    .map(|s| s.len())
                    .filter(|&len| len > 0 || t.sockets.known == n);
                rows.push(format!(
                    "sockets {} sent — recv —",
                    covered(value(total), t.sockets.known, n)
                ));
                for &index in sockets.into_iter().flatten() {
                    let socket = &frame.sockets[index];
                    let r = &socket.row;
                    let proto = match r.protocol {
                        Protocol::Tcp => "TCP",
                        Protocol::Udp => "UDP",
                    };
                    let shared = if socket.shared_across_roots {
                        " shared"
                    } else {
                        ""
                    };
                    rows.push(format!(
                        "{proto}{shared} {} -> {}",
                        r.local,
                        value(r.remote)
                    ));
                    let owners = socket
                        .owners
                        .iter()
                        .map(|o| o.pid.to_string())
                        .collect::<Vec<_>>()
                        .join(",");
                    rows.push(format!("{} owner {}", state(r.state.as_deref()), owners));
                }
            }
        }
        rows
    }

    /// Render a bounded viewport. Dimensions beyond 4096 x 1024 are capped.
    pub fn render(&mut self, frame: &Frame, width: usize, height: usize) -> Screen {
        let (w, h) = (width.min(4096), height.min(1024));
        let layout = Layout::at(w, h);
        let mut rows = vec![String::new(); h];
        let ids = self.agents(frame);
        if h == 0 || w == 0 {
            return Screen { layout, rows };
        }
        let selected = self
            .selected
            .map(|id| label(frame, id))
            .unwrap_or_else(|| "—".into());
        let status = format!(
            "Aeon baseline  {selected}  sort {:?}  /{}",
            self.sort, self.filter
        );
        let header = if self.editing {
            format!("/{}_", self.filter)
        } else {
            status
        };
        if layout != Layout::List {
            put(&mut rows[0], w, &header, 0);
        }
        if layout == Layout::Tabs || (self.expanded && layout == Layout::Wide) {
            let tabs = PANES
                .iter()
                .cycle()
                .skip_while(|&&p| p != self.focus)
                .take(PANES.len())
                .map(|p| p.name())
                .collect::<Vec<_>>()
                .join(" | ");
            put(&mut rows[1], w, &format!(">{tabs}"), 0);
        }
        for pane in PANES {
            let active = pane == self.focus;
            let (y, height, width) = match layout {
                // An expanded pane takes the whole screen below the tabs.
                Layout::Wide if !self.expanded => match pane {
                    Pane::Cpu | Pane::Memory => (1, 4, w / 3),
                    Pane::Network => (1, 4, w - 2 * (w / 3)),
                    Pane::Fds | Pane::Lines => (h - 3, 3, w / 3),
                    Pane::Agents => (5, h - 8, w),
                    Pane::Context => (h - 3, 3, w - 2 * (w / 3)),
                },
                _ if !active => continue,
                Layout::Tabs | Layout::Wide => (2, h - 2, w),
                Layout::List => (0, 1, w),
            };
            let title = format!("{}{}", if active { '>' } else { ' ' }, pane.name());
            let table = pane == Pane::Agents && !self.expanded;
            let summary = layout == Layout::List;
            let mut lines = Vec::new();
            if table {
                let index = ids
                    .iter()
                    .position(|id| Some(*id) == self.selected)
                    .unwrap_or(0);
                let capacity = if summary { 1 } else { height - 1 };
                let start = (index + 1).saturating_sub(capacity);
                for &id in ids.iter().skip(start).take(capacity) {
                    let t = &frame.trees[&id].1;
                    let mark = if Some(id) == self.selected { '>' } else { ' ' };
                    let padding = if summary { 0 } else { 22 };
                    lines.push(format!(
                        "{mark}{:<padding$} CPU {} RSS {} B  Open {}  Context —  In/Out —",
                        label(frame, id),
                        share(t),
                        count(&t.resident_bytes, t),
                        count(&t.open_resources, t)
                    ));
                }
                if lines.is_empty() {
                    lines.push("—".into());
                }
            } else {
                lines = self.details(frame, pane);
            }
            let offset = if active && !table {
                self.line = self.line.min(lines.len() - 1);
                self.line
            } else {
                0
            };
            let area = &mut rows[y..y + height];
            if summary {
                let text = if self.editing {
                    header.clone()
                } else {
                    let scope = if table {
                        String::new()
                    } else {
                        format!("{selected} ")
                    };
                    format!("{} {scope}{}", pane.name(), lines[offset..].join("  "))
                };
                self.column = self.column.min(text.chars().count().saturating_sub(width));
                put(&mut area[0], width, &text, self.column);
            } else {
                put(&mut area[0], width, &title, 0);
                let visible = &lines[offset..(offset + height - 1).min(lines.len())];
                let pan = if active {
                    let longest = visible.iter().map(|s| s.chars().count()).max().unwrap_or(0);
                    self.column = self.column.min(longest.saturating_sub(width));
                    self.column
                } else {
                    0
                };
                for (i, row) in area[1..].iter_mut().enumerate() {
                    put(row, width, visible.get(i).map_or("", String::as_str), pan);
                }
            }
        }
        if layout == Layout::List {
            // Below the focused pane's line, one agent per row.
            let selected = ids
                .iter()
                .position(|id| Some(*id) == self.selected)
                .unwrap_or(0);
            let start = (selected + 1).saturating_sub(h - 1);
            for (row, &id) in rows[1..].iter_mut().zip(ids.iter().skip(start)) {
                let mark = if Some(id) == self.selected { '>' } else { ' ' };
                let text = format!("{mark}{} {}", label(frame, id), share(&frame.trees[&id].1));
                *row = String::new();
                put(row, w, &text, 0);
            }
            for row in &mut rows[1 + ids.len().min(h - 1)..] {
                *row = " ".repeat(w);
            }
        }
        Screen { layout, rows }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn put_appends_from_offset_cut_to_width_and_pads() {
        let mut row = String::new();
        put(&mut row, 4, "hi", 0);
        assert_eq!(row, "hi  ");

        let mut row = String::new();
        put(&mut row, 2, "abcdef", 0);
        assert_eq!(row, "ab");

        let mut row = String::from("ab");
        put(&mut row, 5, "abcdef", 1);
        assert_eq!(row, "abbcdef");

        let mut row = String::from("ab");
        put(&mut row, 2, "xyz", 5);
        assert_eq!(row, "ab  ");
    }

    #[test]
    fn value_dash_for_none_and_text_for_some() {
        let none: Option<i32> = None;
        assert_eq!(value(none), "—");
        let three: Option<i32> = Some(3);
        assert_eq!(value(three), "3");
    }

    #[test]
    fn covered_appends_counts_only_when_known_is_below_total() {
        assert_eq!(covered("x".to_string(), 1, 2), "x [1/2]");
        assert_eq!(covered("x".to_string(), 2, 2), "x");
    }

    #[test]
    fn percent_formats_some_and_dash_for_none() {
        assert_eq!(percent(Some(0.1234)), "12.3%");
        assert_eq!(percent(None), "—");
    }

    #[test]
    fn state_dash_for_missing_empty_too_long_or_non_printable() {
        assert_eq!(state(None), "—");
        assert_eq!(state(Some("")), "—");
        let long = "x".repeat(65);
        assert_eq!(state(Some(long.as_str())), "—");
        assert_eq!(state(Some("a\u{1}b")), "—");
        assert_eq!(state(Some("héllo")), "—");
        assert_eq!(state(Some("running ok")), "running ok");
    }
}
