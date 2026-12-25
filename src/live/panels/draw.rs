// SPDX-License-Identifier: BSD-3-Clause
//! What stands in each panel.
use super::{
    Computer, Count, Data, Event, History, Hit, Kind, MenuItem, Meter, Mood, Panel, Provider, Row,
    RowKind, Second, State, Writer,
    canvas::{Canvas, Rect, Style, first_fit, rows_note, width},
    inspector,
    layout::{self, Need},
    runs,
    theme::Ink,
    themes::THEMES,
};
use crate::words::{ago, count, gigabytes, largest, percent, span};

pub type Hits = Vec<(Rect, Hit)>;

pub fn screen(data: &Data, (w, h): (usize, usize)) -> (Canvas, Hits, usize) {
    let mut c = Canvas::new(w, h);
    let mut hits = Hits::new();
    head(&mut c, &mut hits, data, w);
    let below = data.rows.iter().filter(|r| r.kind == RowKind::Task).count();
    let rows = 1 + data.rows.len().max(1);
    let need = Need {
        providers: data.providers.len(),
        table: [rows, rows + below],
        inspects: data.inspected.is_some(),
    };
    let bars = 1 + usize::from(data.second.is_some());
    let middle = Rect::new(0, 1, w, h - 1 - bars);
    let (places, edges) = layout::places(middle, data.shown, &need, &data.sizes);
    let mut offset = 0;
    let mut whole = Vec::new();
    let window = data.inspected.as_ref();
    let window = window.map(|of| (inspector::place(middle, places, data.panel), of));
    for (panel, r) in Panel::ALL.into_iter().zip(places) {
        // Not what the inspector covers.
        let covered = |(at, _): &(Rect, _)| {
            r.is_some_and(|r| {
                r.x >= at.x && r.right() <= at.right() && r.y >= at.y && r.y + r.h <= at.y + at.h
            })
        };
        let Some(r) = r.filter(|_| !window.as_ref().is_some_and(covered)) else {
            continue;
        };
        frame(&mut c, &mut hits, r, panel, data);
        match panel {
            Panel::Computer => computer(&mut c, r, &data.computer),
            Panel::Providers => providers(&mut c, &mut hits, r, data),
            Panel::Agents => agents(&mut c, &mut hits, r, data),
            Panel::Events => events(&mut c, &mut hits, r, data),
            Panel::Ledger => ledger(&mut c, &mut hits, r, data),
        }
        whole.push((r, Hit::Panel(panel)));
    }
    // A border counts before the panels it stands between, and after what is
    // written on it.
    let edges = edges.into_iter().map(|d| (d.at, Hit::Edge(d)));
    if let Some((r, of)) = window {
        let free = |at: &Rect| {
            at.right() <= r.x || at.x >= r.right() || at.y + at.h <= r.y || at.y >= r.y + r.h
        };
        hits.retain(|(at, _)| free(at));
        let bar;
        (offset, bar) = inspector::draw(&mut c, r, data.offset, of, "Esc closes");
        hits.extend(bar);
        // In the providers' place it has their borders, too.
        let own = places[Panel::Providers as usize] == Some(r);
        hits.extend(edges.filter(|(at, _)| own || free(at)));
        hits.push((r, Hit::Inspector));
    } else {
        hits.extend(edges);
    }
    hits.extend(whole);
    if places == [None; 5] && data.inspected.is_none() {
        let text = "Every panel is hidden. The keys 1 to 5 bring them back.";
        c.put(((w - width(text)) / 2, h / 2), text, Ink::Dim, w);
    }
    if let Some(of) = &data.second {
        second(&mut c, &mut hits, h - 2, of);
    }
    menu(&mut c, &mut hits, h - 1, data);
    if let Some(of) = &data.runs {
        // The counts and the menu still take a click.
        hits.retain(|(at, hit)| matches!(hit, Hit::Count(_)) || at.y == h - 1);
        offset = runs::draw(&mut c, &mut hits, of);
    }
    if let Some(window) = &data.window {
        hits.retain(|(at, _)| at.y == h - 1);
        offset = window.draw(&mut c, &mut hits, middle);
    }
    // The menu stays, and the open one unless this is an answer to it.
    let under = if data.beside && data.second.is_some() {
        2
    } else {
        1
    };
    said(&mut c, &mut hits, h - under, &data.said);
    (c, hits, offset)
}

/// The panel's frame: its key and name, and by what it is sorted.
fn frame(c: &mut Canvas, hits: &mut Hits, r: Rect, panel: Panel, data: &Data) {
    let (number, name, letter) = panel.title();
    let on = data.panel == panel;
    let ink = if on {
        Ink::Focus
    } else {
        Ink::Box(panel as u8)
    };
    c.frame(r, ink, number, name, Some(letter));
    // Its name selects it; the rest of the line may be a border to move.
    hits.push((
        Rect::new(r.x + 2, r.y, width(name) + 3, 1),
        Hit::Panel(panel),
    ));
    let sort = &data.sorts[panel as usize];
    let n = width(sort);
    // Notch, arrow, word, arrow, notch.
    if sort.is_empty() || n + width(name) + 16 > r.w {
        return;
    }
    let x = r.right() - n - 8;
    let key = Style::from(Ink::Key).bold();
    c.put((x, r.y), "┐", ink, 1);
    c.put((x + 1, r.y), "<", key, 1);
    c.put((x + 3, r.y), sort, Ink::Text, n);
    c.put((x + 4 + n, r.y), ">", key, 1);
    c.put((x + 2, r.y), " ", Ink::Text, 1);
    c.put((x + 3 + n, r.y), " ", Ink::Text, 1);
    c.put((x + 5 + n, r.y), "┌", ink, 1);
    hits.push((Rect::new(x, r.y, 3, 1), Hit::Sort(panel, false)));
    hits.push((Rect::new(x + 3, r.y, n + 3, 1), Hit::Sort(panel, true)));
}

/// The scroll bar of a list, which the mouse can move, and in the upper line
/// of its frame which of its rows show: between the panel's name and what it
/// is sorted by, with the keys in the panel that the arrows go through.
fn scroll(c: &mut Canvas, hits: &mut Hits, r: Rect, rows: [usize; 3], (panel, data): Of) {
    if let Some(track) = c.scroll(r, rows) {
        hits.push((track, Hit::Scroll(Some(panel), track, rows[2] - rows[1])));
    }
    let (number, name, _) = panel.title();
    let from = r.x + 4 + width(number) + width(name).min(r.w.saturating_sub(8));
    let sort = width(&data.sorts[panel as usize]);
    let to = match sort == 0 || sort + width(name) + 16 > r.w {
        true => r.right().saturating_sub(2),
        false => r.right().saturating_sub(sort + 9),
    };
    let keys: &[&str] = match data.panel == panel {
        true => &["Up Down select"],
        false => &[],
    };
    c.note((from, to), r.y, &rows_note("rows", rows, keys));
}

/// A panel, and all that is drawn.
type Of<'a> = (Panel, &'a Data);

/// Questions and answers, down to the row `end`.
fn said(c: &mut Canvas, hits: &mut Hits, end: usize, said: &[String]) {
    let w = c.width();
    let lines = said.iter().flat_map(|s| inspector::wrap(s, w - 2));
    let lines: Vec<_> = lines.take(4).collect();
    let from = end - lines.len();
    let r = Rect::new(0, from, w, lines.len());
    if !lines.is_empty() {
        c.clear(r);
        hits.retain(|(at, _)| at.y < from || at.y >= end);
    }
    for (i, line) in lines.iter().enumerate() {
        c.put((1, from + i), line, Style::default().bold(), w - 2);
    }
}

fn cells(i: &MenuItem) -> usize {
    match i.key {
        "" => width(&i.word),
        key => width(key) + 1 + width(&i.word),
    }
}

fn item(c: &mut Canvas, (x, y): (usize, usize), i: &MenuItem) {
    if i.chosen {
        c.choose(Rect::new(x.saturating_sub(1), y, cells(i) + 2, 1));
    }
    let key = match i.usable {
        // Blue in all themes: it is the one that opens the inspector.
        true if i.key == "Enter" => Style::from(Ink::Rest(75)).bold(),
        true => Style::from(Ink::Key).bold(),
        false => Style::from(Ink::Dim).dim(),
    };
    let word = if i.usable { Ink::Text.into() } else { key };
    let word = if i.chosen {
        Style { bold: true, ..word }
    } else {
        word
    };
    let n = c.put((x, y), i.key, key, usize::MAX);
    c.put((x + n + usize::from(n > 0), y), &i.word, word, usize::MAX);
}

/// The menu on row `y`, in the colours of the first line: no ground of its
/// own. It draws the items it is given, all of them and in their order: the
/// ones from `aside` on at the right end, the others from the left. Which
/// ones a narrow screen has is decided where the list is made.
fn menu(c: &mut Canvas, hits: &mut Hits, y: usize, data: &Data) {
    let w = c.width();
    if !data.foot.is_empty() {
        c.put((1, y), &data.foot, Ink::Dim, w.saturating_sub(2));
        return;
    }
    let items = &data.menu;
    let aside = data.aside.min(items.len());
    let gap = gap(data.tight);
    let mut end = w.saturating_sub(1);
    for (n, i) in items.iter().enumerate().skip(aside).rev() {
        let x = end.saturating_sub(cells(i));
        item(c, (x, y), i);
        hits.push((Rect::new(x, y, cells(i), 1), Hit::Menu(n)));
        if n > aside && !data.tight {
            c.put((x.saturating_sub(2), y), "·", Ink::Dim, 1);
        }
        end = x.saturating_sub(gap);
    }
    row(c, hits, (y, end, gap), &items[..aside]);
}

/// The cells between two items; a dot has room only among three.
fn gap(tight: bool) -> usize {
    if tight { 2 } else { 3 }
}

/// These from the left, before the column `end` and so far apart.
fn row(c: &mut Canvas, hits: &mut Hits, (y, end, gap): (usize, usize, usize), items: &[MenuItem]) {
    let mut x = 1;
    for (n, i) in items.iter().enumerate() {
        if x + cells(i) > end {
            break;
        }
        if x > 1 && gap > 2 {
            c.put((x - 2, y), "·", Ink::Dim, 1);
        }
        item(c, (x, y), i);
        hits.push((Rect::new(x, y, cells(i), 1), Hit::Menu(n)));
        x += cells(i) + gap;
    }
}

/// A last line of these keys alone.
pub fn keys(c: &mut Canvas, hits: &mut Hits, y: usize, items: &[MenuItem]) {
    let end = c.width().saturating_sub(2);
    row(c, hits, (y, end, gap(false)), items);
}

/// The open menu above the last line: what its items are, the items, then
/// what they are for.
fn second(c: &mut Canvas, hits: &mut Hits, y: usize, of: &Second) {
    let mut x = 1;
    if !of.title.is_empty() {
        let title = Style::from(Ink::Title).bold();
        x += 2 + c.put((x, y), of.title, title, usize::MAX);
    }
    for (n, i) in of.items.iter().enumerate() {
        if x + cells(i) + 1 > c.width() {
            break;
        }
        item(c, (x, y), i);
        hits.push((Rect::new(x, y, cells(i), 1), Hit::Second(n)));
        x += cells(i) + gap(of.tight);
    }
    let room = c.width().saturating_sub(x + 1);
    if room >= width(&of.subject) {
        c.put((x, y), &of.subject, Ink::Dim, room);
    }
}

/// A word of the first line with the letter of it that is its key.
fn keyed(c: &mut Canvas, x: usize, text: &str, letter: char) {
    c.put((x, 0), text, Ink::Dim, width(text));
    if let Some((before, _)) = text.split_once(letter) {
        let key = Style::from(Ink::Letter).bold();
        c.put((x + width(before), 0), &letter.to_string(), key, 1);
    }
}

/// The first line: date and time, what needs a look, the counts of the day,
/// and the colours. Without room for all of it the seconds leave first, then
/// the date, then the last counts.
fn head(c: &mut Canvas, hits: &mut Hits, data: &Data, w: usize) {
    let mut x = 3 + c.put((1, 0), "Aeon", Style::from(Ink::Title).bold(), 4);
    if data.admin {
        x += 2 + c.put((x, 0), "ADMIN", Style::from(Ink::WARN).bold(), 5);
    }
    let theme = format!("theme {}", THEMES[data.theme % THEMES.len()].name);
    let from = w - 1 - width(&theme);
    keyed(c, from, &theme, 'm');
    hits.push((Rect::new(from, 0, width(&theme), 1), Hit::Theme));
    let end = from - 2;
    let cells = |clock: &str, counts: &[Count]| {
        let alert = usize::from(!data.alert.is_empty()) * (2 + width(&data.alert));
        let counts: usize = counts.iter().map(|n| 2 + width(&n.text)).sum();
        width(clock) + alert + counts
    };
    let tries = (0..=data.counts.len()).rev();
    let mut tries = tries.flat_map(|n| data.clocks.iter().map(move |clock| (clock, n)));
    let found = tries.find(|(clock, n)| x + cells(clock, &data.counts[..*n]) <= end);
    let Some((clock, n)) = found.or_else(|| Some((data.clocks.last()?, 0))) else {
        return;
    };
    x += 2 + c.put((x, 0), clock, Ink::Text, w);
    if !data.alert.is_empty() {
        let mark = Style::from(Ink::WARN).bold();
        x += 2 + c.put((x, 0), &data.alert, mark, end.saturating_sub(x));
    }
    for (i, count) in data.counts[..n].iter().enumerate() {
        keyed(c, x, &count.text, count.letter);
        let n = width(&count.text);
        hits.push((Rect::new(x, 0, n, 1), Hit::Count(i)));
        x += n + 2;
    }
}

/// How warm a use of a resource is: up to a third there is room enough.
fn warmth(share: f64) -> Ink {
    Ink::heat((share - 0.3) / 0.7)
}

/// How warm the use of one task is: half of the computer is much.
fn task_warmth(share: f64) -> Ink {
    Ink::heat(2. * share)
}

/// The colour of a half of a graph at this height of it, 0 to 1.
fn shade(traffic: bool, below: bool, height: f64) -> Ink {
    let n = (100. * height) as u8;
    match (traffic, below) {
        (false, false) => Ink::Heat(n),
        (false, true) => Ink::Rest(n),
        (true, false) => Ink::Received(n),
        (true, true) => Ink::Sent(n),
    }
}

/// A graph of the last samples in dots, two in each cell, to both sides of
/// its middle: the first half grows upwards, the second downwards.
pub(super) fn mirrored(c: &mut Canvas, r: Rect, meter: &Meter) {
    // The dots of a column, from the middle outwards.
    const UP: [[u32; 4]; 2] = [[0x40, 0x04, 0x02, 0x01], [0x80, 0x20, 0x10, 0x08]];
    const DOWN: [[u32; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];
    if r.h < 2 || meter.full <= 0. {
        return;
    }
    let upper = r.h.div_ceil(2);
    for (half, tall) in meter.halves.iter().zip([upper, r.h - upper]) {
        let below = std::ptr::eq(half, &meter.halves[1]);
        let steps = 4 * tall;
        let samples = 2 * r.w;
        let first = half.history.len().saturating_sub(samples);
        let before = samples - (half.history.len() - first);
        let at = |i: usize| {
            i.checked_sub(before)
                .and_then(|i| half.history.get(first + i))
        };
        // What was read is at least a dot: nothing at all is unread.
        let dots = |v: &f64| ((v / meter.full * steps as f64).round() as usize).clamp(1, steps);
        for column in 0..r.w {
            let pair = [at(2 * column), at(2 * column + 1)].map(|v| v.map_or(0, dots));
            for row in 0..tall {
                let mut sign = 0x2800;
                for (n, bits) in pair.into_iter().zip(if below { DOWN } else { UP }) {
                    let here = n.saturating_sub(4 * row).min(4);
                    sign |= bits[..here].iter().sum::<u32>();
                }
                let y = match below {
                    true => r.y + upper + row,
                    false => r.y + upper - 1 - row,
                };
                if let Some(sign) = char::from_u32(sign).filter(|_| sign != 0x2800) {
                    let ink = shade(meter.traffic, below, (row as f64 + 0.5) / tall as f64);
                    c.put((r.x + column, y), sign.encode_utf8(&mut [0; 4]), ink, 1);
                }
            }
        }
    }
}

const SIGNS: [&str; 8] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

/// A small graph of blocks, one sample in each cell: in a single row eight
/// heights say more than the four of dots.
fn blocks(c: &mut Canvas, r: Rect, history: &History, full: f64, ink: Ink) {
    let steps = 8 * r.h;
    let newest = history.iter().rev().take(r.w);
    for (i, v) in newest.enumerate() {
        let tall = ((v / full * steps as f64).round() as usize).clamp(1, steps);
        for row in 0..r.h {
            let here = tall.saturating_sub(8 * row).min(8);
            if here > 0 {
                let place = (r.right() - 1 - i, r.y + r.h - 1 - row);
                c.put(place, SIGNS[here - 1], ink, 1);
            }
        }
    }
}

fn computer(c: &mut Canvas, r: Rect, computer: &Computer) {
    let whole = r;
    let r = r.inner();
    let grade = &computer.grade;
    let ink = grade.short.map_or(Ink::Dim, |short| Ink::heat(4. * short));
    let badge = Style::from(ink).bold().turned();
    let mut x = r.x;
    if !grade.letter.is_empty() {
        x += 2 + c.put((x, r.y), &format!(" {} ", grade.letter), badge, 10);
    }
    x += c.put(
        (x, r.y),
        &grade.reason,
        Ink::Text,
        r.right().saturating_sub(x),
    );
    let tail = "grade of this computer for the agents' work";
    if x + width(tail) + 4 <= r.right() {
        c.put_right((r.right(), r.y), tail, Ink::Dim, r.w);
    }
    // Two by two when each graph has two rows then, or all beside each other.
    let square = r.h >= 9;
    let columns = if square { 2 } else { 4 };
    let gap = if square { 3 } else { 2 };
    let wide = (r.w - gap * (columns - 1)) / columns;
    let top = r.y + if r.h >= 11 { 2 } else { 1 };
    let foot = r.y + r.h;
    let space = usize::from(r.h >= 11);
    let tall = match square {
        true => (foot - top - space) / 2,
        false => foot - top,
    };
    for (i, meter) in computer.meters.iter().take(4).enumerate() {
        // The last column ends where the panel does.
        let column = i % columns;
        let x = match column + 1 == columns {
            true => r.right() - wide,
            false => r.x + column * (wide + gap),
        };
        // The lower ones stand on the foot, the free row is above them.
        let (y, h) = match i / columns {
            0 if square => (top, foot - top - space - tall),
            0 => (top, tall),
            _ => (foot - tall, tall),
        };
        gauge(c, Rect::new(x, y, wide, h), meter);
    }
    // What the two halves are, in the frame.
    let back = format!("last {}", span(computer.step * (2 * wide) as u32));
    let words = [
        ("▲", Ink::CALM),
        (" agents  ", Ink::Dim),
        ("▼", Ink::Rest(50)),
        (" all else  ", Ink::Dim),
        (&back, Ink::Dim),
    ];
    let cells: usize = words.iter().map(|(text, _)| width(text)).sum();
    let (mut x, y) = (whole.right() - 4 - cells, whole.y + whole.h - 1);
    c.put((x, y), &" ".repeat(cells + 2), Ink::Text, cells + 2);
    x += 1;
    for (text, ink) in words {
        x += c.put((x, y), text, ink, usize::MAX);
    }
}

/// A resource: its name and figures, and the graph beneath.
fn gauge(c: &mut Canvas, r: Rect, meter: &Meter) {
    let figures = |n: usize| -> Vec<(String, Ink)> {
        let halves = meter.halves.iter().zip(["▲", "▼"]).enumerate();
        let known = halves.filter(|(_, (h, _))| !h.figure.is_empty());
        let one = |(i, (h, sign)): (usize, (&super::Half, &str))| {
            (
                // The blank, as the sign is wider than its cell in some fonts.
                format!(" {sign} {}", h.figure),
                shade(meter.traffic, i == 1, 0.5),
            )
        };
        known.map(one).take(n).collect()
    };
    let word = if meter.word.is_empty() {
        String::new()
    } else {
        format!(" {}", meter.word)
    };
    // What matters least leaves first: the long name, the word, the half
    // that is the rest.
    let tries = [
        (0, true, 2),
        (1, true, 2),
        (2, true, 2),
        (1, false, 2),
        (2, false, 2),
    ];
    let more = [
        (1, true, 1),
        (2, true, 1),
        (1, false, 1),
        (2, false, 1),
        (2, false, 0),
    ];
    let cells = |&(name, says, n): &(usize, bool, usize)| {
        let parts: usize = figures(n).iter().map(|(t, _)| width(t)).sum();
        let word = if says { width(&word) } else { 0 };
        width(meter.names[name]) + 1 + width(&meter.figure) + word + parts
    };
    let found = tries.into_iter().chain(more).find(|t| cells(t) <= r.w);
    let (name, says, n) = found.unwrap_or((2, false, 0));
    let mut x = r.x;
    let mut put = |text: &str, style: Style| x += c.put((x, r.y), text, style, r.right() - x);
    put(meter.names[name], Style::default().bold());
    put(" ", Style::default());
    let ink = meter.share.map_or(Ink::Dim, warmth);
    put(&meter.figure, Style::from(ink).bold());
    if says {
        put(&word, ink.into());
    }
    for (text, ink) in figures(n) {
        put(&text, ink.into());
    }
    let note = first_fit(&meter.notes, r.right().saturating_sub(x + 2));
    c.put_right((r.right(), r.y), note, Ink::Dim, r.w);
    mirrored(
        c,
        Rect::new(r.x, r.y + 1, r.w, r.h.saturating_sub(1)),
        meter,
    );
}

/// How the balance stands to an even pace: in words, and as a colour.
pub fn pace(p: &Provider) -> (String, Ink) {
    // What is paid as it is used has no reset, and so no pace.
    if p.money.is_some() {
        let left = p.left.map(|left| format!("{} left", percent(left)));
        return (left.unwrap_or_default(), Ink::Dim);
    }
    let (Some(left), Some(even)) = (p.left, p.even) else {
        return (String::new(), Ink::Dim);
    };
    let points = (100. * (left - even)).round() as i64;
    match points {
        ..=-10 => (format!("{}% short", -points), Ink::BAD),
        -9..=-3 => (format!("{}% short", -points), Ink::WARN),
        -2..=2 => ("on pace".into(), Ink::CALM),
        _ => (format!("{points}% spare"), Ink::CALM),
    }
}

fn balance(p: &Provider) -> String {
    let share = || p.left.map_or("-".into(), percent);
    p.money.clone().unwrap_or_else(share)
}

/// What is left as a bar, with a mark where an even pace would be; of money
/// what is left of the last payment, without a mark.
fn bar(c: &mut Canvas, (x, y): (usize, usize), room: usize, p: &Provider) {
    let Some(share) = p.left else {
        let text = if p.money.is_some() {
            "paid in: not known"
        } else {
            "balance not known"
        };
        c.put((x, y), text, Ink::Dim, room);
        return;
    };
    let ink = if p.even.is_none() {
        Ink::CALM
    } else {
        pace(p).1
    };
    let full = ((share * room as f64).round() as usize).min(room);
    c.put((x, y), &"━".repeat(full), ink, room);
    c.put((x + full, y), &"─".repeat(room - full), Ink::Track, room);
    if let Some(even) = p.even {
        let mark = ((even * room as f64) as usize).min(room.saturating_sub(1));
        c.put((x + mark, y), "┃", Style::from(Ink::Title).bold(), 1);
    }
}

/// A line for each: its name, the bar with the mark of an even pace, how it
/// stands to that, and what is left. The inspector has the rest.
fn providers(c: &mut Canvas, hits: &mut Hits, r: Rect, data: &Data) {
    let area = r.inner();
    let count = data.providers.len();
    if count == 0 {
        c.put(
            (area.x, area.y),
            "No provider is known yet.",
            Ink::Dim,
            area.w,
        );
    }
    // The selected one is always on the screen.
    let first = data
        .provider
        .map_or(0, |on| (on + 1).saturating_sub(area.h));
    for (i, p) in data.providers.iter().enumerate().skip(first).take(area.h) {
        let y = area.y + i - first;
        let edge = Rect::new(area.x - 1, y, area.w + 2, 1);
        hits.push((edge, Hit::Provider(i)));
        if data.provider == Some(i) {
            c.choose(edge);
            c.put((area.x - 1, y), "▸", Style::from(Ink::Key).bold(), 1);
        }
        let (words, ink) = pace(p);
        let right = area.right();
        let figure = if p.even.is_none() { Ink::Text } else { ink };
        c.put_right((right, y), &balance(p), Style::from(figure).bold(), 7);
        c.put((right - 18, y), &words, ink, 10);
        c.put((area.x, y), &p.name, Style::default().bold(), 10);
        let from = area.x + 11;
        bar(c, (from, y), (right - 20).saturating_sub(from), p);
    }
    let rows = [first, area.h, count];
    scroll(c, hits, r, rows, (Panel::Providers, data));
}

/// The columns of the table, from its right end.
struct Columns {
    r: Rect,
    /// Where each begins, and the cells it has.
    state: usize,
    graph: (usize, usize),
    processor: usize,
    memory: usize,
    time: usize,
    /// Where the title of a task and its model begin, if they have room.
    title: Option<usize>,
    agent: usize,
}

const STATE: usize = 9;
/// The cells of a task's number.
const NAME: usize = 6;
/// What fills the graph of a task: alone it seldom takes more of the computer.
const TASK_FULL: f64 = 0.25;

impl Columns {
    fn new(r: Rect, rows: &[Row]) -> Self {
        // Half a screen of 120 columns has no room for the graphs.
        let narrow = r.w < 72;
        let gap = if narrow { 8 } else { 9 };
        let time = r.right();
        let memory = time - gap;
        let processor = memory - gap;
        let cells = match r.w {
            0..72 => 0,
            72..100 => 10,
            _ => 20,
        };
        let graph = processor - if narrow { 5 } else { 6 } - cells;
        let state = graph - if narrow { 0 } else { 2 } - STATE;
        // Mark, branch, number of the task.
        let least = NAME + if narrow { 4 } else { 5 };
        // As wide as the longest number needs, behind its lines; what is much
        // longer is no number and is cut.
        let tasks = rows.iter().filter(|row| row.kind == RowKind::Task);
        let ends = tasks.map(|row| {
            let deep = level(row).unwrap_or(0) + 1;
            3 + deep * step(r.w) + width(&row.name)
        });
        let first = r.x + ends.max().unwrap_or(0).clamp(least, least + NAME + 3);
        let room = state - 2 - first;
        let title = (room >= 40).then_some(first);
        Self {
            r,
            state,
            graph: (graph, cells),
            processor,
            memory,
            time,
            title,
            agent: title.map_or(first, |t| t + room - 20),
        }
    }

    fn head(&self, c: &mut Canvas) {
        let y = self.r.y;
        let mut put = |x: usize, text: &str| c.put((x, y), text, Ink::Dim, 20);
        put(self.r.x + 2, "Provider, task");
        if self.title.is_some() {
            put(self.agent, "Agent");
        }
        put(self.state, "State");
        for (right, text) in [
            (self.processor, "CPU"),
            (self.memory, "Memory"),
            (self.time, "Time"),
        ] {
            c.put_right((right, y), text, Ink::Dim, 8);
        }
    }

    fn figures(&self, c: &mut Canvas, y: usize, row: &Row) {
        if let Some(cpu) = row.processor {
            c.put_right((self.processor, y), &percent(cpu), task_warmth(cpu), 5);
        }
        if let Some(memory) = row.memory {
            c.put_right((self.memory, y), &gigabytes(memory), Ink::Text, 8);
        }
        if let Some(time) = row.time {
            c.put_right((self.time, y), &span(time), Ink::Text, 7);
        }
    }
}

impl Kind {
    pub fn shown(self) -> (&'static str, Ink) {
        match self {
            Kind::Finished => ("✓ finished", Ink::CALM),
            Kind::Failed => ("× failed", Ink::BAD),
            Kind::Rejected => ("× rejected", Ink::WARN),
            Kind::Lost => ("○ lost", Ink::WARN),
            Kind::Struck => ("× struck", Ink::WARN),
            Kind::Flagged => ("! flagged", Ink::WARN),
            Kind::Ended => ("○ ended", Ink::Dim),
        }
    }
}

impl State {
    pub fn shown(&self) -> (String, Ink) {
        let (sign, ink) = match self.mood {
            Mood::Works => ("●", Ink::CALM),
            Mood::Rests => ("○", Ink::Dim),
            Mood::Held => ("■", Ink::WARN),
            Mood::Bad => ("▲", Ink::BAD),
        };
        match self.word.is_empty() {
            true => (String::new(), ink),
            false => (format!("{sign} {}", self.word), ink),
        }
    }
}

fn agents(c: &mut Canvas, hits: &mut Hits, r: Rect, data: &Data) {
    let area = r.inner();
    let columns = Columns::new(area, &data.rows);
    columns.head(c);
    let rows = area.h - 1;
    let list = &data.rows;
    if list.is_empty() {
        c.put((area.x + 2, area.y + 1), data.none, Ink::Dim, area.w - 2);
        return;
    }
    let tasks = list.iter().filter(|r| r.kind == RowKind::Task).count();
    let tall = if list.len() + tasks <= rows { 2 } else { 1 };
    let height = |row: &Row| if row.kind == RowKind::Task { tall } else { 1 };
    let on = data.row.filter(|on| *on < list.len());
    // The selected row is always on the screen.
    let mut first = 0;
    let last = on.unwrap_or(0);
    while list[first..=last].iter().map(height).sum::<usize>() > rows {
        first += 1;
    }
    let mut y = area.y + 1;
    let foot = area.y + area.h;
    let mut shown = 0;
    // Which lines go on below the row, by how deep they stand.
    let mut goes = [false; DEEPEST];
    for (i, row) in list.iter().enumerate() {
        let h = height(row);
        if let Some(level) = level(row) {
            goes[level] = !row.last;
            goes[level + 1..].fill(false);
        } else {
            goes = [false; DEEPEST];
        }
        if i < first {
            continue;
        }
        let under = list.get(i + 1).and_then(level) > level(row);
        if y + h > foot {
            break;
        }
        let edge = Rect::new(area.x - 1, y, area.w + 2, h);
        hits.push((edge, Hit::Row(i)));
        if on == Some(i) {
            c.choose(edge);
            c.put((area.x - 1, y), "▸", Style::from(Ink::Key).bold(), 1);
        }
        match row.kind {
            RowKind::Provider => provider_row(c, &columns, y, row),
            RowKind::Task => task_row(
                c,
                &columns,
                Rect::new(area.x, y, area.w, h),
                row,
                (&goes, under),
            ),
            RowKind::Note => {
                let x = branch(
                    c,
                    &columns,
                    Rect::new(area.x, y, area.w, 1),
                    row,
                    (&goes, under),
                );
                let room = match row.processor.or(row.memory) {
                    Some(_) => columns.processor - 6 - x,
                    None => area.right() - x,
                };
                c.put((x, y), &row.title, Ink::Dim, room);
                columns.figures(c, y, row);
            }
        }
        y += h;
        shown += 1;
    }
    let rows = [first, shown, list.len()];
    scroll(c, hits, r, rows, (Panel::Agents, data));
}

fn provider_row(c: &mut Canvas, columns: &Columns, y: usize, row: &Row) {
    let x = columns.r.x;
    if row.folded {
        c.put((x, y), "+", Style::from(Ink::Key).bold(), 1);
    }
    let used = c.put((x + 2, y), &row.name, Style::default().bold(), 16);
    let from = x + 4 + used;
    c.put(
        (from, y),
        &row.title,
        Ink::Dim,
        columns.state.saturating_sub(from + 1),
    );
    c.put((columns.state, y), &row.more, Ink::Dim, STATE);
    columns.figures(c, y, row);
}

/// The lines that lead to a row; where its text begins. Each level's line
/// stands under the first letter of the row that it belongs to, and `goes` on
/// beside all rows of the levels below it.
fn branch(
    c: &mut Canvas,
    columns: &Columns,
    r: Rect,
    row: &Row,
    (goes, under): (&[bool; DEEPEST], bool),
) -> usize {
    let step = step(columns.r.w);
    let deep = level(row).unwrap_or(0);
    let at = |level: usize| r.x + 2 + level * step;
    for level in (0..deep).filter(|level| goes[*level]) {
        for y in r.y..r.y + r.h {
            c.put((at(level), y), "│", Ink::Frame, 1);
        }
    }
    let sign = if row.last { "└" } else { "├" };
    c.put((at(deep), r.y), sign, Ink::Frame, 1);
    if r.h > 1 {
        if goes[deep] {
            c.put((at(deep), r.y + 1), "│", Ink::Frame, 1);
        }
        // Down to its own first one.
        if under {
            c.put((at(deep + 1), r.y + 1), "│", Ink::Frame, 1);
        }
    }
    at(deep + 1)
}

/// Cells from one level's line to the next one's.
fn step(w: usize) -> usize {
    if w < 72 { 1 } else { 2 }
}

/// Levels of lines that are told apart.
const DEEPEST: usize = 4;

/// The level of the line that leads to a row; None: a provider has none.
fn level(row: &Row) -> Option<usize> {
    (row.kind != RowKind::Provider).then(|| row.depth.clamp(1, DEEPEST) - 1)
}

fn task_row(
    c: &mut Canvas,
    columns: &Columns,
    r: Rect,
    row: &Row,
    lines: (&[bool; DEEPEST], bool),
) {
    let y = r.y;
    let x = branch(c, columns, r, row, lines);
    let from = columns.title.unwrap_or(columns.agent);
    let style = if row.dim {
        Style::default().dim()
    } else {
        Style::default().bold()
    };
    c.put((x, y), &row.name, style, from.saturating_sub(x + 1));
    if let Some(title) = columns.title {
        c.put((title, y), &row.title, Ink::Text, columns.agent - title - 2);
    }
    let room = columns.state - 1 - columns.agent;
    // Without a second line, the title says more than the model.
    match columns.title.is_none() && r.h == 1 && !row.title.is_empty() {
        true => c.put((columns.agent, y), &row.title, Ink::Text, room),
        false => c.put((columns.agent, y), &row.agent, Ink::Dim, room),
    };
    let (word, ink) = row.state.shown();
    c.put((columns.state, y), &word, ink, STATE);
    // The second line says what else is known, up to the graph. A table
    // without a column for the title has it there too, and needs it all.
    let (graph_x, cells) = columns.graph;
    let tall = if columns.title.is_some() { r.h } else { 1 };
    let warm = task_warmth(row.processor.unwrap_or(0.));
    blocks(
        c,
        Rect::new(graph_x, y, cells, tall),
        &row.history,
        TASK_FULL,
        warm,
    );
    columns.figures(c, y, row);
    if r.h > 1 {
        match columns.title {
            Some(from) => {
                c.put((from, y + 1), &row.more, Ink::Dim, graph_x - 2 - from);
            }
            None => {
                let from = columns.agent;
                let room = r.right() - from;
                let used = c.put((from, y + 1), &row.title, Ink::Text, room);
                let seam = if used > 0 && !row.more.is_empty() {
                    " · "
                } else {
                    ""
                };
                let more = format!("{seam}{}", row.more);
                c.put((from + used, y + 1), &more, Ink::Dim, room - used);
            }
        }
    }
}

fn events(c: &mut Canvas, hits: &mut Hits, r: Rect, data: &Data) {
    let events: &[Event] = &data.events;
    let area = r.inner();
    let on = data.event.filter(|on| *on < events.len());
    // The selected event is always on the screen.
    let first = on.map_or(0, |on| (on + 1).saturating_sub(area.h));
    for (i, e) in events.iter().enumerate().skip(first).take(area.h) {
        let y = area.y + i - first;
        let edge = Rect::new(area.x - 1, y, area.w + 2, 1);
        hits.push((edge, Hit::Event(i)));
        if on == Some(i) {
            c.choose(edge);
            c.put((area.x - 1, y), "▸", Style::from(Ink::Key).bold(), 1);
        }
        c.put_right((area.x + 7, y), &ago(e.ago), Ink::Dim, 7);
        let (word, ink) = e.kind.shown();
        c.put((area.x + 9, y), word, ink, 10);
        let x = area.x + 20;
        let used = c.put(
            (x, y),
            &e.task,
            Style::default().bold(),
            area.right().saturating_sub(x).min(NAME),
        );
        let x = x + used.max(NAME) + 1;
        let whole = format!("{}: {}", e.title, e.why);
        let tries = match (e.title.is_empty(), e.why.is_empty()) {
            (_, true) => [e.title.clone(), String::new()],
            (true, false) => [e.why.clone(), String::new()],
            (false, false) => [whole, e.title.clone()],
        };
        let room = area.right().saturating_sub(x);
        let text = match first_fit(&tries, room) {
            // A part of it, with room for more than a word, is better than none.
            "" if room >= 9 => &tries[0],
            text => text,
        };
        c.put((x, y), text, Ink::Text, room);
    }
    if events.is_empty() {
        c.put((area.x, area.y), "Nothing has ended yet.", Ink::Dim, area.w);
        return;
    }
    let rows = [first, area.h, events.len()];
    scroll(c, hits, r, rows, (Panel::Events, data));
    if data.inspected.is_none() {
        let hint = match on {
            Some(_) => "Enter or a click inspects",
            None => "Tab or e selects",
        };
        c.on_frame(r, r.y + r.h - 1, hint);
    }
}

/// The hosts with the agents that write from them, as the agents' table has
/// the providers with their tasks.
fn ledger(c: &mut Canvas, hits: &mut Hits, r: Rect, data: &Data) {
    let area = r.inner();
    let list = &data.writers;
    // From the right end: the last record, all, and those of a minute.
    let last = area.right();
    let bytes = last - 5;
    let records = bytes - 8;
    let rate = records - 8;
    let cells = if area.w >= 72 { 20 } else { 0 };
    let graph = rate - 6 - cells;
    // A narrow one has the state's sign without its word.
    let says = if area.w >= 52 { STATE } else { 2 };
    let state = graph - says - usize::from(cells > 0);
    c.put(
        (area.x + 2, area.y),
        if says == STATE { "Host, agent" } else { "Host" },
        Ink::Dim,
        state - area.x - 3,
    );
    c.put(
        (state, area.y),
        if says == STATE { "State" } else { "" },
        Ink::Dim,
        STATE,
    );
    for (right, text) in [
        (rate, "/min"),
        (records, "Records"),
        (bytes, "Size"),
        (last, "Last"),
    ] {
        c.put_right((right, area.y), text, Ink::Dim, 7);
    }
    let whole = first_fit(&data.ledger, r.w.saturating_sub(18));
    if !whole.is_empty() {
        c.on_frame(r, r.y + r.h - 1, whole);
    }
    let rows = area.h - 1;
    if list.is_empty() {
        c.put(
            (area.x + 2, area.y + 1),
            "No record is read yet.",
            Ink::Dim,
            area.w - 2,
        );
        return;
    }
    let on = data.writer.filter(|on| *on < list.len());
    let first = on.map_or(0, |on| (on + 1).saturating_sub(rows));
    for (i, w) in list.iter().enumerate().skip(first).take(rows) {
        let y = area.y + 1 + i - first;
        let edge = Rect::new(area.x - 1, y, area.w + 2, 1);
        hits.push((edge, Hit::Writer(i)));
        if on == Some(i) {
            c.choose(edge);
            c.put((area.x - 1, y), "▸", Style::from(Ink::Key).bold(), 1);
        }
        writer_row(c, area.x, y, w, (state, says));
        blocks(
            c,
            Rect::new(graph, y, cells, 1),
            &w.history,
            1.,
            Ink::Received(60),
        );
        let dim = |on: bool| if on { Ink::Text } else { Ink::Dim };
        let pace = if w.rate > 0. {
            format!("{:.1}", w.rate)
        } else {
            "-".into()
        };
        c.put_right((rate, y), &pace, dim(w.rate > 0.), 6);
        c.put_right((records, y), &count(w.records), Ink::Text, 7);
        c.put_right((bytes, y), &gigabytes(w.bytes), Ink::Text, 7);
        let ago = w.ago.map_or("-".into(), largest);
        c.put_right((last, y), &ago, Ink::Dim, 4);
    }
    scroll(c, hits, r, [first, rows, list.len()], (Panel::Ledger, data));
}

fn writer_row(c: &mut Canvas, x: usize, y: usize, w: &Writer, (state, says): (usize, usize)) {
    let from = match w.host {
        true => {
            if w.folded {
                c.put((x, y), "+", Style::from(Ink::Key).bold(), 1);
            }
            x + 2
        }
        false => {
            c.put((x + 2, y), if w.last { "└" } else { "├" }, Ink::Frame, 1);
            x + 4
        }
    };
    let style = if w.host {
        Style::default().bold()
    } else {
        Ink::Text.into()
    };
    let room = state.saturating_sub(from + 1);
    let used = c.put((from, y), &w.name, style, room);
    if room > used + 6 {
        let at = from + used + 2;
        let used = c.put((at, y), &w.title, Ink::Dim, room - used - 2);
        // Only whole: a part of a name is none.
        let left = (state.saturating_sub(1)).saturating_sub(at + used + 2);
        let key = first_fit(&w.key, left);
        c.put((at + used + 2, y), key, Ink::Dim, left);
    }
    let (word, ink) = w.state.shown();
    let sign = word.split(' ').next().unwrap_or_default();
    c.put(
        (state, y),
        if says == STATE { &word } else { sign },
        ink,
        says,
    );
}
