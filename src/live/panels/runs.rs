// SPDX-License-Identifier: BSD-3-Clause
//! The window with the runs of one count, over the panels or under the first
//! line of the classic view: what sums them up, then two lines for each.
use super::{
    Hit, Inspected,
    canvas::{Canvas, Rect, Style, cells, fit, width},
    inspector::{self, wrap},
    theme::{Depth, Ink},
    themes::THEMES,
};

type Hits = Vec<(Rect, Hit)>;

/// The widest it gets: longer lines are hard to follow.
const WIDEST: usize = 124;
/// The tallest that the details of a run get.
const TALLEST: usize = 32;
/// The other columns leave one by one before a name has less than this.
const NAME: usize = 24;
/// Between two columns.
const GAP: usize = 2;
/// The line of a run of which nothing more is known.
pub const UNRECORDED: &str = "unrecorded";

/// A run and its summary.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ran {
    pub task: String,
    /// The text of the second column.
    pub title: String,
    pub agent: String,
    pub took: String,
    pub when: String,
    pub ago: String,
    /// The second line, and what it ends with, which is never cut for it.
    pub summary: String,
    pub then: String,
}

#[derive(Default)]
pub struct Runs {
    /// The cells it may take, and whether it stands in their middle or at
    /// their top.
    pub area: Rect,
    pub centred: bool,
    /// The word of the count, and the letter of it that is its key.
    pub title: &'static str,
    pub letter: char,
    pub heading: Vec<String>,
    /// The days to choose from, each with its key, and the ones that show.
    pub spans: [(char, &'static str); 3],
    pub span: Option<usize>,
    /// What happened at the time that stands with each run.
    pub stamp: &'static str,
    /// The runs have names, which stand in the second column. Without them it
    /// has the summaries, or its room goes to the agents.
    pub named: bool,
    /// How many lines a run has where the screen is high enough. With one, its
    /// summary is its `title`.
    pub lines: usize,
    /// Those that show, from `first` on, of so many; and the selected one.
    pub rows: Vec<Ran>,
    pub first: usize,
    pub count: usize,
    pub on: usize,
    /// The details of that one, when they are open.
    pub of: Option<Inspected>,
    pub offset: usize,
}

/// How a list of so many runs fits.
pub struct Fit {
    pub r: Rect,
    pub heading: Vec<String>,
    pub shown: usize,
    /// The lines of each run.
    tall: usize,
}

pub fn fit_runs(area: Rect, heading: &[String], count: usize, lines_each: usize) -> Fit {
    let w = area.w.min(WIDEST);
    let room = area.h.saturating_sub(2);
    let mut lines: Vec<_> = heading
        .iter()
        .flat_map(|line| wrap(line, w.saturating_sub(4).max(1)))
        .collect();
    if count > 0 {
        // A low screen needs its lines for the runs.
        lines.truncate((room / 3).min(6));
    }
    lines.truncate(room);
    // The names of the columns take a line, too.
    let left = room.saturating_sub(lines.len() + 1);
    let tall = if left >= 4 { lines_each } else { 1 };
    let shown = (left / tall).min(count);
    let rows = if count > 0 { 1 + tall * shown } else { 0 };
    let h = (lines.len() + rows + 2).min(area.h);
    Fit {
        r: middle(area, w, h),
        heading: lines,
        shown,
        tall,
    }
}

impl Runs {
    fn place(&self, r: Rect) -> Rect {
        let y = if self.centred { r.y } else { self.area.y };
        Rect { y, ..r }
    }
}

fn middle(area: Rect, w: usize, h: usize) -> Rect {
    Rect::new(area.x + (area.w - w) / 2, area.y + (area.h - h) / 2, w, h)
}

/// The first row that shows when the scroll bar is taken to line `y` of the
/// screen, counted from 1.
pub fn first(track: Rect, hidden: usize, y: u16) -> usize {
    let last = track.h.saturating_sub(1).max(1);
    let at = usize::from(y).saturating_sub(1 + track.y).min(last);
    (at * hidden + last / 2) / last
}

/// Draws it and gives the first line of the details as it fits.
pub fn draw(c: &mut Canvas, hits: &mut Hits, of: &Runs) -> usize {
    if of.area.w < 8 || of.area.h < 3 {
        return 0;
    }
    if let Some(run) = &of.of {
        let w = of.area.w.min(WIDEST);
        let h = inspector::tall(run, w).min(TALLEST).min(of.area.h);
        let r = of.place(middle(of.area, w, h));
        let (offset, bar) = inspector::draw(c, r, of.offset, run, "Esc goes back");
        hits.extend(bar);
        hits.push((r, Hit::Inspector));
        return offset;
    }
    let Fit {
        r,
        heading,
        shown,
        tall,
    } = fit_runs(of.area, &of.heading, of.count, of.lines);
    let r = of.place(r);
    c.clear(r);
    c.frame(r, Ink::Focus, "", of.title, Some(of.letter));
    spans(c, hits, r, of);
    let area = r.inner();
    for (i, line) in heading.iter().enumerate() {
        let style = match i {
            0 => Style::default().bold(),
            _ => Ink::Text.into(),
        };
        c.put((area.x, area.y + i), line, style, area.w);
    }
    let mut y = area.y + heading.len();
    if of.count > 0 && y < area.y + area.h {
        let columns = Columns::new(area, of);
        columns.head(c, y, of);
        y += 1;
        for (i, run) in of.rows.iter().enumerate().take(shown) {
            let edge = Rect::new(area.x - 1, y, area.w + 2, tall);
            hits.push((edge, Hit::Run(of.first + i)));
            if of.first + i == of.on {
                c.choose(edge);
                c.put((area.x - 1, y), "▸", Style::from(Ink::Key).bold(), 1);
            }
            columns.row(c, y, run, tall);
            y += tall;
        }
        if let Some(track) = c.scroll(r, [of.first, shown, of.count]) {
            hits.push((track, Hit::Scroll(None, track, of.count - shown)));
        }
        let hint = format!(
            "{} of {} · Enter details · f decides · Esc closes",
            of.on + 1,
            of.count
        );
        c.on_frame(r, r.y + r.h - 1, &hint);
    } else {
        c.on_frame(r, r.y + r.h - 1, "Esc closes");
    }
    // A click on it is no click beside it.
    hits.push((r, Hit::Inspector));
    0
}

/// The days to choose from, in the frame.
fn spans(c: &mut Canvas, hits: &mut Hits, r: Rect, of: &Runs) {
    let one = |(_, name): &(char, &str)| 2 + width(name);
    let all: usize = of.spans.iter().map(one).sum::<usize>() + 2 * GAP;
    if all + width(of.title) + 12 > r.w {
        return;
    }
    let mut x = r.right() - 3 - all;
    c.put((x - 1, r.y), &" ".repeat(all + 2), Ink::Text, all + 2);
    for (i, (key, name)) in of.spans.iter().enumerate() {
        let from = x;
        let key = key.to_string();
        x += c.put((x, r.y), &key, Style::from(Ink::Letter).bold(), 1);
        let style = match of.span == Some(i) {
            true => Style::from(Ink::Title).bold(),
            false => Ink::Dim.into(),
        };
        x += 1 + c.put((x + 1, r.y), name, style, usize::MAX);
        hits.push((Rect::new(from, r.y, x - from, 1), Hit::Span(i)));
        x += GAP;
    }
}

/// The cells of each column; none for one that has left.
struct Columns {
    x: usize,
    /// The word over the second one.
    title: &'static str,
    task: usize,
    name: usize,
    agent: usize,
    took: usize,
    when: usize,
    ago: usize,
}

impl Columns {
    fn new(area: Rect, of: &Runs) -> Self {
        let widest = |head: &str, text: &dyn Fn(&Ran) -> &str| {
            let rows = of.rows.iter().map(|r| width(text(r)));
            rows.max().unwrap_or(0).max(width(head))
        };
        let mut all = Self {
            x: area.x,
            title: if of.named { "Name" } else { "" },
            // Whole wherever there is room for it.
            task: widest("Task", &|r| &r.task).min(area.w),
            name: 0,
            agent: widest("Agent", &|r| &r.agent).min(20),
            took: widest("Took", &|r| &r.took),
            when: widest(of.stamp, &|r| &r.when),
            ago: widest("", &|r| &r.ago),
        };
        let gap = |n: usize| if n > 0 { n + GAP } else { 0 };
        let used =
            |all: &Self| all.task + gap(all.agent) + gap(all.took) + gap(all.when) + gap(all.ago);
        let blank = !of.named && of.lines > 1;
        let least = match blank {
            true => 0,
            false => GAP + widest(all.title, &|r| &r.title).min(NAME),
        };
        // The name is the last one to give way.
        if used(&all) + least > area.w {
            all.took = 0;
        }
        if used(&all) + least > area.w {
            all.when = 0;
        }
        if used(&all) + least > area.w {
            all.agent = 0;
        }
        if used(&all) + least.min(GAP + 1) > area.w {
            all.ago = 0;
        }
        let room = area.w.saturating_sub(used(&all));
        match blank {
            true if all.agent > 0 => all.agent += room,
            true => {}
            false => all.name = room.saturating_sub(GAP),
        }
        all
    }

    fn put(&self, c: &mut Canvas, y: usize, texts: [(&str, Style); 6]) {
        let sizes = [
            self.task, self.name, self.agent, self.took, self.when, self.ago,
        ];
        let mut x = self.x;
        for (i, ((text, style), room)) in texts.into_iter().zip(sizes).enumerate() {
            if room == 0 {
                continue;
            }
            // Figures stand under each other by their ends.
            match i {
                0..=2 => c.put((x, y), text, style, room),
                _ => c.put_right((x + room, y), text, style, room),
            };
            x += room + GAP;
        }
    }

    fn head(&self, c: &mut Canvas, y: usize, of: &Runs) {
        let names = ["Task", self.title, "Agent", "Took", of.stamp, ""];
        self.put(c, y, names.map(|name| (name, Ink::Dim.into())));
    }

    fn row(&self, c: &mut Canvas, y: usize, run: &Ran, tall: usize) {
        let text = Style::from(Ink::Text);
        // The word for nothing is the faintest, also without colours.
        let quiet = |said: &str| match said {
            UNRECORDED => Style::from(Ink::Dim).dim(),
            _ => Ink::Dim.into(),
        };
        let second = match self.title {
            "" => quiet(&run.title),
            _ => text,
        };
        let texts = [
            (run.task.as_str(), Style::default().bold()),
            (&run.title, second),
            (&run.agent, text),
            (&run.took, text),
            (&run.when, text),
            (&run.ago, Ink::Dim.into()),
        ];
        self.put(c, y, texts);
        if tall < 2 {
            return;
        }
        let from = self.x + GAP;
        let gaps = [self.name, self.agent, self.took, self.when, self.ago];
        let all: usize = gaps.iter().filter(|n| **n > 0).map(|n| n + GAP).sum();
        let room = (self.task + all).saturating_sub(GAP);
        let then = match run.then.is_empty() {
            true => String::new(),
            false => format!(" · {}", run.then),
        };
        let then = fit(&then, room);
        let used = c.put(
            (from, y + 1),
            &run.summary,
            quiet(&run.summary),
            room.saturating_sub(width(&then)),
        );
        c.put((from + used, y + 1), &then, Ink::Dim, room - used);
    }
}

/// The window by itself for the classic view, `height` rows from the top of
/// the screen on, in the terminal's own colours; and in signs that every
/// terminal has, unless it has the others.
pub fn alone(of: &Runs, height: usize, signs: bool) -> (Vec<String>, Hits, usize) {
    let mut c = Canvas::new(of.area.w, height);
    let mut hits = Hits::new();
    let offset = draw(&mut c, &mut hits, of);
    let mut rows = c.rows(&THEMES[0], Depth::None);
    if !signs {
        rows = rows.iter().map(|row| plain(row)).collect();
    }
    (rows, hits, offset)
}

/// The row in signs that every terminal has.
pub fn plain(row: &str) -> String {
    let mut out = String::with_capacity(row.len());
    for c in row.chars() {
        let sign = match c {
            _ if c.is_ascii() => c,
            '╭' | '╮' | '╰' | '╯' => '+',
            '─' => '-',
            '│' => '|',
            '┐' | '┌' => ' ',
            '╥' | '║' | '╨' => '#',
            '▸' => '>',
            '…' => '.',
            '·' => ',',
            '×' => 'x',
            '✓' | '○' => '*',
            // As many cells as it had.
            _ => {
                out.push_str(&"?".repeat(cells(c)));
                continue;
            }
        };
        out.push(sign);
    }
    out
}
