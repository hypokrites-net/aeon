// SPDX-License-Identifier: BSD-3-Clause
//! One task or chat in full, in the providers' place, so that both lists
//! stay in sight.
use super::{
    Hit, Inspected, Panel,
    canvas::{Canvas, Rect, Style, fit, width},
    layout::Places,
    theme::Ink,
};
use crate::live::panes::signed_column;

/// Where the names of the figures end.
const NAMES: usize = 10;

/// `text` in lines of at most `room` cells, broken between words.
pub fn wrap(text: &str, room: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split_whitespace() {
        let word = fit(word, room);
        let line = lines.last_mut().expect("never empty");
        if line.is_empty() {
            line.push_str(&word);
        } else if width(line) + 1 + width(&word) <= room {
            line.push(' ');
            line.push_str(&word);
        } else {
            lines.push(word);
        }
    }
    lines
}

/// Its place in `r`: that of the providers, else all there is on the larger
/// side of the list the user is in, else the whole.
pub fn place(r: Rect, places: Places, panel: Panel) -> Rect {
    let fits = |r: &Rect, rows: usize| r.w >= 44 && r.h >= rows;
    if let Some(p) = places[Panel::Providers as usize].filter(|p| fits(p, 13)) {
        return p;
    }
    let Some(l) = places[panel as usize] else {
        return r;
    };
    let sides = [
        Rect::new(r.x, r.y, l.x - r.x, r.h),
        Rect::new(l.right(), r.y, r.right() - l.right(), r.h),
        Rect::new(r.x, r.y, r.w, l.y - r.y),
        Rect::new(r.x, l.y + l.h, r.w, r.y + r.h - l.y - l.h),
    ];
    let sides = sides.into_iter().filter(|s| fits(s, 12));
    sides.max_by_key(|s| s.w * s.h).unwrap_or(r)
}

/// The same, with every word whole: a longer one goes on in the next line.
fn wrap_whole(text: &str, room: usize) -> Vec<String> {
    let room = room.max(1);
    let mut words = Vec::new();
    for word in text.split_whitespace() {
        if width(word) <= room {
            words.push(word.to_owned());
            continue;
        }
        let mut part = String::new();
        for c in word.chars() {
            if width(&part) + width(c.encode_utf8(&mut [0; 4])) > room {
                words.push(std::mem::take(&mut part));
            }
            part.push(c);
        }
        words.push(part);
    }
    wrap(&words.join(" "), room)
}

/// A line: what stands at its start and at [`NAMES`].
enum Line {
    Head(&'static str),
    Pair(String, String),
    /// What was done, how long ago, and who signed it.
    Step(String, String, Option<(usize, String, Ink)>),
    Text(String),
}

fn lines(of: &Inspected, room: usize, free: bool) -> Vec<Line> {
    let mut all = Vec::new();
    let gap = |all: &mut Vec<Line>| {
        if free && !all.is_empty() {
            all.push(Line::Text(String::new()));
        }
    };
    let texts =
        |all: &mut Vec<Line>, text: &str| all.extend(wrap(text, room).into_iter().map(Line::Text));
    if !of.why.is_empty() {
        texts(&mut all, &of.why);
        gap(&mut all);
    }
    for (name, text) in &of.facts {
        // One long word, such as a fingerprint, begins further left where that
        // keeps it whole.
        let long = width(text);
        let beside = room.saturating_sub(NAMES);
        if name.is_empty() && !text.contains(' ') && (beside..=room).contains(&long) {
            all.push(Line::Text(" ".repeat(NAMES.min(room - long)) + text));
            continue;
        }
        for (i, line) in wrap_whole(text, beside).into_iter().enumerate() {
            let name = if i == 0 { *name } else { "" };
            all.push(Line::Pair(name.into(), line));
        }
    }
    if !of.last.is_empty() {
        gap(&mut all);
        all.push(Line::Head("Last message"));
        texts(&mut all, &of.last);
    }
    if !of.steps.is_empty() {
        gap(&mut all);
        all.push(Line::Head(
            of.steps_are.unwrap_or("Steps, the newest first"),
        ));
        let room = room.saturating_sub(NAMES);
        let signed = of.steps.iter().filter(|s| !s.signed.is_empty());
        let widths = signed.map(|s| (width(&s.text), width(&s.signed)));
        let widths: Vec<_> = widths.collect();
        let at = signed_column(&widths, room);
        for step in &of.steps {
            let ink = if step.refused { Ink::BAD } else { Ink::Dim };
            // Behind the text where both fit, else under it: neither is cut.
            let used = width(&step.text);
            if used + 2 <= at && at + width(&step.signed) <= room {
                let signed = Some((at, step.signed.clone(), ink));
                all.push(Line::Step(step.ago.clone(), step.text.clone(), signed));
                continue;
            }
            all.push(Line::Step(step.ago.clone(), step.text.clone(), None));
            let under = wrap(&step.signed, room).into_iter();
            let under = under.filter(|l| !l.is_empty());
            all.extend(under.map(|l| Line::Step("".into(), "".into(), Some((0, l, ink)))));
        }
    }
    if !of.more.is_empty() {
        gap(&mut all);
        all.push(Line::Head("Details"));
        for line in &of.more {
            texts(&mut all, line);
        }
    }
    all
}

/// The rows it needs with its frame in a place this wide.
pub fn tall(of: &Inspected, w: usize) -> usize {
    let head = 3 + usize::from(of.state.is_some());
    head + lines(of, w.saturating_sub(4), true).len()
}

/// Draws it from line `offset` on and gives that as it fits; `leave` says how
/// it closes.
pub fn draw(
    c: &mut Canvas,
    r: Rect,
    offset: usize,
    of: &Inspected,
    leave: &str,
) -> (usize, Option<(Rect, Hit)>) {
    c.clear(r);
    c.frame(r, Ink::Focus, "", &of.what, None);
    c.on_frame(r, r.y, &of.at);
    let area = r.inner();
    let (x, foot) = (area.x, area.y + area.h);
    let used = c.put((x, area.y), &of.name, Style::default().bold(), area.w);
    let gap = usize::from(used > 0);
    let room = area.w.saturating_sub(used + gap);
    c.put((x + used + gap, area.y), &of.title, Ink::Text, room);
    let mut y = area.y + 1;
    if let Some((word, ink, note)) = &of.state {
        let used = c.put((x, y), word, *ink, area.w);
        c.put(
            (x + used + 1, y),
            note,
            Ink::Dim,
            area.w.saturating_sub(used + 1),
        );
        y += 1;
    }
    let all = lines(of, area.w, area.h >= 17);
    let rows = foot.saturating_sub(y);
    let offset = offset.min(all.len().saturating_sub(rows));
    for line in all.iter().skip(offset).take(rows) {
        match line {
            Line::Head(text) => _ = c.put((x, y), text, Style::from(Ink::Title).bold(), area.w),
            Line::Text(text) => _ = c.put((x, y), text, Ink::Text, area.w),
            Line::Pair(name, text) => {
                c.put((x, y), name, Ink::Dim, NAMES - 1);
                c.put(
                    (x + NAMES, y),
                    text,
                    Ink::Text,
                    area.w.saturating_sub(NAMES),
                );
            }
            Line::Step(ago, text, signed) => {
                c.put_right((x + NAMES - 2, y), ago, Ink::Dim, NAMES - 2);
                let (at, room) = (x + NAMES, area.w.saturating_sub(NAMES));
                c.put((at, y), text, Ink::Text, room);
                if let Some((gap, signed, ink)) = signed {
                    c.put((at + gap, y), signed, *ink, room.saturating_sub(*gap));
                }
            }
        }
        y += 1;
    }
    let track = c.scroll(r, [offset, rows, all.len()]);
    let hidden = all.len().saturating_sub(rows);
    let bar = track.map(|track| (track, Hit::Scroll(None, track, hidden)));
    let below = all.len().saturating_sub(offset + rows);
    let hint = match (offset, below) {
        (0, 0) => leave.to_owned(),
        (_, 0) => format!("K scrolls up, {leave}"),
        (_, n) => format!("{n} more lines: J, {leave}"),
    };
    c.on_frame(r, r.y + r.h - 1, &hint);
    (offset, bar)
}
