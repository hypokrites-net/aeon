// SPDX-License-Identifier: BSD-3-Clause
//! The table of the processes as both views draw it, on made-up processes.
use super::super::{
    Snapshot,
    board::tests::{rows, send},
    jobs::Pick,
    panels::{
        Edge,
        table::{CPU, PID, PLACE, PROCESS, THREADS, WHAT},
    },
    render,
};
use super::crowd::{CLAUDE, comes, crowd, goes, open, uses};
use chrono::Duration;

const SIZES: [(u16, u16); 6] = [
    (80, 24),
    (100, 40),
    (120, 40),
    (160, 45),
    (200, 60),
    (240, 60),
];

fn provider() -> Pick {
    Pick::Provider(CLAUDE.into())
}

/// The cells of the screen that the details' table stands in: the row of its
/// heading, its first cell and the one behind its last.
fn place(all: &[String]) -> (usize, usize, usize) {
    let heading = |r: &&String| r.contains("Process ") && r.contains(" CPU");
    let y = all.iter().position(|r| heading(&r));
    let y = y.unwrap_or_else(|| panic!("no heading\n{}", all.join("\n")));
    let cells: Vec<char> = all[y].chars().collect();
    let from = all[y][..all[y].find("Process ").unwrap()].chars().count();
    let side = |x: &usize| "│╥║╨".contains(cells[*x]);
    (y, from, (from..cells.len()).find(side).unwrap() - 1)
}

/// The table as the screen has it: its heading, then its rows.
fn table(s: &Snapshot) -> Vec<String> {
    let all = rows(s);
    let (y, from, to) = place(&all);
    let cut = |r: &String| -> String { r.chars().skip(from).take(to - from).collect() };
    let lines = all[y..].iter().map(|r| cut(r).trim_end().to_owned());
    let ends = |l: &String| l.is_empty() || l.starts_with('─') || l == "Details";
    lines.take_while(|l| !ends(l)).collect()
}

/// The cell behind the name of a column.
fn end(head: &str, name: &str) -> usize {
    let at = head.find(name);
    let at = at.unwrap_or_else(|| panic!("no {name} in {head}"));
    head[..at].chars().count() + name.chars().count()
}

/// What stands before the cell `end` of a line, back to the gap between two
/// columns; nothing where the line has blanks there.
fn figure(line: &str, end: usize) -> String {
    let cells: Vec<char> = line.chars().collect();
    let text: String = cells.iter().take(end).collect();
    if cells.len() < end || text.ends_with(' ') {
        return String::new();
    }
    // Behind it the next column's gap begins, or the line is over.
    assert!(cells.get(end).is_none_or(|c| *c == ' '), "{line}");
    text[text.rfind("  ").map_or(0, |at| at + 2)..].to_owned()
}

/// Every figure of every row ends in the cell its heading ends in, and is the
/// one that the table holds.
#[track_caller]
fn in_columns(s: &Snapshot) -> Vec<String> {
    let lines = table(s);
    let data = s.view.procs.table.as_ref().unwrap();
    assert_eq!(lines.len(), 1 + data.rows.len(), "{lines:#?}");
    let figures = ["CPU", "Memory", "Threads", "Age", "PID"];
    let shown = figures.iter().filter(|name| lines[0].contains(**name));
    for name in shown {
        let column = CPU + figures.iter().position(|f| f == name).unwrap();
        let end = end(&lines[0], name);
        // The row of the idle ones has no number: its key may be said there.
        let rows = lines[1..].iter().zip(&data.rows);
        for (line, row) in rows.filter(|(_, row)| !row.cells[column].is_empty()) {
            assert_eq!(figure(line, end), row.cells[column], "{name}\n{lines:#?}");
        }
    }
    lines
}

#[test]
fn the_details_of_a_provider_have_every_figure_under_its_heading() {
    for size in SIZES {
        let mut s = crowd(6);
        s.size = size;
        open(&mut s, provider());
        send(&mut s, b" ");
        let lines = in_columns(&s);
        // One process is one row: the sum, eleven of them, and no more.
        assert_eq!(lines.len(), 13, "{size:?} {lines:#?}");
        assert!(lines[1].starts_with("12 processes "), "{lines:#?}");
        // 100% and 0.1% alike, and a name of any length.
        let cpu = end(&lines[0], "CPU");
        let all: Vec<_> = lines[1..].iter().map(|l| figure(l, cpu)).collect();
        for share in ["253.6%", "25.5%", "0.1%", "0.0%"] {
            assert!(all.iter().any(|f| f == share), "{share} {lines:#?}");
        }
        assert!(lines.iter().all(|l| !l.contains("crashpad-handler-of")));
        if lines[0].contains("What it is") {
            assert!(lines.iter().any(|l| l.contains(" helper crashpad-h… ")));
        }
    }
}

#[test]
fn the_columns_stay_while_figures_change_and_rows_come_and_go() {
    for size in SIZES {
        let mut s = crowd(6);
        s.size = size;
        open(&mut s, provider());
        send(&mut s, b" ");
        let before = in_columns(&s);
        let (y, from, to) = place(&rows(&s));
        // Another figure in every column: none moves, and none of its row.
        uses(&mut s, 1000, 1.);
        uses(&mut s, 1003, 0.001);
        s.refresh_detail();
        let changed = in_columns(&s);
        assert_eq!(changed[0], before[0], "{size:?}");
        assert!(changed.iter().any(|l| l.contains("100.0%")), "{changed:#?}");
        // A row comes, with a number as long as a number gets, and one goes.
        comes(&mut s, 4_194_304, "renderer", None, 123_456);
        s.refresh_detail();
        let more = in_columns(&s);
        assert_eq!((more.len(), &more[0]), (before.len() + 1, &before[0]));
        goes(&mut s, 1001);
        goes(&mut s, 4_194_304);
        s.refresh_detail();
        let fewer = in_columns(&s);
        assert_eq!((fewer.len(), &fewer[0]), (before.len() - 1, &before[0]));
        assert_eq!(place(&rows(&s)), (y, from, to), "{size:?}");
    }
}

/// The numbers of the processes in the order of their rows.
fn pids(s: &Snapshot) -> Vec<String> {
    let table = s.view.procs.table.as_ref().unwrap();
    let rows = table.rows.iter().filter(|r| !r.cells[PID].is_empty());
    rows.map(|r| r.cells[PID].clone()).collect()
}

#[test]
fn the_rows_are_sorted_by_cpu_then_memory_and_stay_so_for_a_few_seconds() {
    let mut s = crowd(6);
    open(&mut s, provider());
    send(&mut s, b" ");
    // The most CPU first, and of those with none the most memory.
    let first = pids(&s);
    let all = [
        "210", "200", "102", "101", "1000", "100", "1001", "1002", "1005", "1004", "1003",
    ];
    assert_eq!(first, all);
    // The next readings say otherwise: no row jumps.
    for second in 1..5 {
        s.now += Duration::seconds(1);
        uses(&mut s, 1002, 0.1 * f64::from(second));
        uses(&mut s, 1000, 0.);
        s.refresh_detail();
        assert_eq!(pids(&s), first, "after {second}s");
        in_columns(&s);
    }
    // One that comes stands behind the others until then.
    comes(&mut s, 2000, "renderer", Some(0.9), 1);
    s.refresh_detail();
    assert_eq!(pids(&s)[..first.len()], first);
    assert_eq!(pids(&s).last().unwrap(), "2000");
    s.now += Duration::seconds(1);
    s.refresh_detail();
    let sorted = pids(&s);
    assert_eq!(sorted[..3], ["2000", "210", "200"], "{sorted:?}");
    assert_eq!(sorted[3], "1002");
    assert!(sorted.iter().position(|p| p == "1000") > sorted.iter().position(|p| p == "102"));
}

#[test]
fn processes_that_are_alike_and_idle_are_one_row_that_space_opens() {
    let mut s = crowd(38);
    s.size = (200, 60);
    open(&mut s, provider());
    let lines = in_columns(&s);
    // 35 renderers at 0.0%; the one of its kind under 0.1% stays a row.
    let last = lines.last().unwrap();
    assert!(last.starts_with("35 more, idle   Space opens "), "{last}");
    assert!(last.contains("  claude helpe"), "{last}");
    assert!(lines.iter().any(|l| l.contains("helper crashpad-h…")));
    assert_eq!(lines.len(), 2 + 8 + 1, "{lines:#?}");
    assert!(lines[1].starts_with("44 processes "), "{lines:#?}");
    // Their memory together: 35 of 103 to 137 MiB.
    let memory = end(&lines[0], "Memory");
    assert_eq!(figure(last, memory), "4.4 GB");
    // One of them works again: it is a row of its own at once.
    uses(&mut s, 1020, 0.5);
    s.refresh_detail();
    let lines = in_columns(&s);
    assert!(lines.last().unwrap().starts_with("34 more, idle "));
    assert!(lines[lines.len() - 2].contains(" 1020"), "{lines:#?}");
    // One that shows as 0.1% is not among those that show as idle.
    uses(&mut s, 1021, 0.0007);
    s.refresh_detail();
    let lines = in_columns(&s);
    assert!(lines.last().unwrap().starts_with("33 more, idle "));
    let row = lines.iter().find(|l| l.contains(" 1021")).unwrap();
    assert_eq!(figure(row, end(&lines[0], "CPU")), "0.1%");
    // Space opens the row and closes it again, in both views.
    send(&mut s, b" ");
    assert_eq!(pids(&s).len(), 43);
    assert!(!table(&s).concat().contains("more, idle"));
    send(&mut s, b" ");
    assert_eq!(pids(&s).len(), 10);
    s.view.board = None;
    s.size = (120, 40);
    s.reconcile();
    s.refresh_detail();
    assert!(render(&s).0.contains("33 more, idle   Space opens "));
    send(&mut s, b" ");
    assert!(!render(&s).0.contains("more, idle"));
    // A print has no key: it has every process.
    send(&mut s, b" ");
    s.size = (0, 0);
    s.refresh_detail();
    assert_eq!(pids(&s).len(), 43);
}

#[test]
fn an_opened_row_is_not_kept_for_the_next_details() {
    let mut s = crowd(38);
    s.size = (200, 60);
    open(&mut s, provider());
    send(&mut s, b" ");
    assert_eq!(pids(&s).len(), 43);
    // Closed and opened again: the idle ones are one row as before.
    s.view.detail = None;
    s.refresh_detail();
    assert!(s.view.procs.table.is_none());
    open(&mut s, provider());
    assert_eq!(pids(&s).len(), 8);
    send(&mut s, b" ");
    assert_eq!(pids(&s).len(), 43);
    open(&mut s, provider());
    assert_eq!(pids(&s).len(), 8);
    // Where there is no such row, Space opens none that comes later.
    let mut s = crowd(0);
    s.size = (200, 60);
    open(&mut s, provider());
    send(&mut s, b" ");
    for pid in 3000..3004 {
        comes(&mut s, pid, "renderer", Some(0.), 10);
    }
    s.now += Duration::seconds(6);
    s.refresh_detail();
    let lines = in_columns(&s);
    assert!(
        lines.last().unwrap().starts_with("4 more, idle "),
        "{lines:#?}"
    );
}

/// The note in the upper line of the frame that the details stand in.
fn note(all: &[String]) -> (usize, String) {
    let y = all.iter().position(|r| r.contains("┐provider┌")).unwrap();
    let line = all[y].split("┐provider┌").nth(1).unwrap();
    let line = line.split('╮').next().unwrap();
    let before = all[y].split("┐provider┌").next().unwrap().chars().count();
    let said = line.trim_matches(['─', ' ']);
    let end = line.trim_end_matches(['─', ' ']).chars().count();
    (before + 10 + end, said.to_owned())
}

#[test]
fn the_hint_and_the_sums_stay_at_the_top_while_the_rows_scroll() {
    for size in SIZES {
        let mut s = crowd(60);
        s.size = size;
        open(&mut s, provider());
        send(&mut s, b" ");
        let top = rows(&s);
        let sums = |all: &[String]| {
            let y = all
                .iter()
                .position(|r| r.contains(" processes") && r.contains("CPU "));
            let y = y.unwrap_or_else(|| panic!("{size:?} no sums\n{}", all.join("\n")));
            let from = all[y].find("CPU ").unwrap();
            let to = all[y].find(" processes").unwrap();
            (y, from, all[y][from..to].to_owned())
        };
        let (name, _) = (top.iter().position(|r| r.contains(CLAUDE)).unwrap(), ());
        let (at, said) = note(&top);
        assert!(said.starts_with("rows 1-"), "{size:?} {said}");
        assert_eq!(sums(&top).0, name + 1, "right under the name");
        assert!(sums(&top).2.ends_with(" 66"), "{size:?}");
        let mut last = said;
        for offset in [1, 2, 9, 30, 500] {
            s.offset = offset;
            let all = rows(&s);
            assert_eq!(sums(&all), sums(&top), "{size:?} {offset}");
            assert!(all[name].contains(CLAUDE), "{size:?} {offset}");
            let (end, said) = note(&all);
            assert_eq!(end, at, "{size:?} {offset} {said}");
            assert!(said.starts_with("rows ") && said != last, "{said}");
            last = said;
            // The names of the columns are the first line under them, or
            // where the rows before them left them.
            let (heading, from, _) = place(&all);
            if offset >= 9 {
                assert_eq!(heading, name + 2, "{size:?} {offset}");
                in_place(&all, &s);
                // The hint counts the rows under the names, not their line.
                let corner = |y: &usize| all[*y].chars().nth(from - 2) == Some('╰');
                let bottom = (heading..all.len()).find(corner).unwrap();
                let range = last.strip_prefix("rows ").unwrap();
                let (first, rest) = range.split_once('-').unwrap();
                let to = rest.split(' ').next().unwrap();
                let count = |text: &str| text.parse::<usize>().expect(&last);
                let shown = count(to) + 1 - count(first);
                assert_eq!(shown, bottom - heading - 1, "{size:?} {last}");
            }
        }
        assert!(
            last.contains("-67 of 67") || last.contains(" of 7"),
            "{last}"
        );
    }
}

/// The rows under the heading are rows of the table, each in its columns.
#[track_caller]
fn in_place(all: &[String], s: &Snapshot) {
    let (y, from, to) = place(all);
    let cut = |r: &String| -> String { r.chars().skip(from).take(to - from).collect() };
    let data = s.view.procs.table.as_ref().unwrap();
    let whole = data.lines(to - from);
    assert_eq!(cut(&all[y]).trim_end(), whole[0]);
    let next = cut(&all[y + 1]).trim_end().to_owned();
    assert!(whole[1..].contains(&next), "{next}");
}

#[test]
fn the_hint_says_what_is_out_of_sight_whole_or_not_at_all() {
    let mut forms = std::collections::BTreeSet::new();
    for width in 80..=200 {
        let mut s = crowd(60);
        s.size = (width, 40);
        // Borders that somebody moved leave the window little room.
        let board = s.view.board.as_mut().unwrap();
        board.sizes = [(Edge::NarrowLists, 400), (Edge::NarrowProviders, 550)].into();
        open(&mut s, provider());
        let all = rows(&s);
        let (_, said) = note(&all);
        assert!(!all.concat().contains("more lines"), "{width}");
        let keys = [" · J K scroll · Esc closes", " · J K scroll", ""];
        let rest = keys.iter().find_map(|k| said.strip_suffix(k)).unwrap();
        let range = rest.strip_prefix("rows ").unwrap_or(rest);
        let (shown, count) = range.split_once(" of ").expect(&said);
        let (first, last) = shown.split_once('-').expect(&said);
        let number = |text: &str| text.parse::<usize>().expect(&said);
        assert_eq!(number(first), 1, "{width} {said}");
        assert!(number(last) < number(count), "{width} {said}");
        forms.insert(said.replace(|c: char| c.is_ascii_digit(), "0"));
    }
    // The shorter ones where the window is narrow.
    let all = [
        "rows 0-00 of 00",
        "rows 0-00 of 00 · J K scroll",
        "rows 0-00 of 00 · J K scroll · Esc closes",
    ];
    let forms: Vec<_> = forms.iter().map(String::as_str).collect();
    assert_eq!(forms, all);
    // All of it in sight: nothing is said, in neither line of the frame.
    let mut s = crowd(0);
    s.size = (200, 60);
    open(&mut s, provider());
    let all = rows(&s);
    assert_eq!(note(&all).1, "");
    let foot = all.iter().skip_while(|r| !r.contains("┐provider┌"));
    let foot = foot.clone().find(|r| r.contains('╰')).unwrap();
    assert!(!foot.contains("Esc") && !foot.contains("more"), "{foot}");
}

#[test]
fn the_other_panes_say_which_rows_show_in_their_upper_line() {
    let mut s = crowd(0);
    // The tallest window that is too low for all of the list.
    let title = |r: &&String| r.contains("agents and tasks┌");
    let low = (10..30).rev().find_map(|height| {
        s.size = (120, height);
        s.reconcile();
        let all = rows(&s);
        let top = all.iter().find(title)?;
        top.contains(" rows ").then_some(all)
    });
    let all = low.expect("no window is too low for the list");
    let top = all.iter().find(title).unwrap();
    let said = top.split("agents and tasks┌").nth(1).unwrap();
    let said = said.split('╮').next().unwrap();
    assert!(said.contains(" rows 1-"), "{}", all.join("\n"));
    assert!(said.find(" rows 1-") < said.find("< task >"), "{top}");
    let form = said.split("┐<").next().unwrap().trim_matches(['─', ' ']);
    let form = form.replace(|c: char| c.is_ascii_digit(), "0");
    assert_eq!(form.replace("00", "0"), "rows 0-0 of 0", "{top}");
    assert!(!all.concat().contains(" more"), "{all:#?}");
    // Where all rows show, nothing is said.
    s.size = (120, 60);
    let all = rows(&s);
    let top = all.iter().find(|r| r.contains("agents and tasks")).unwrap();
    assert!(!top.contains("rows"), "{top}");
}

#[test]
fn the_plain_views_have_the_figures_under_the_headings_too() {
    let mut s = crowd(38);
    s.view.board = None;
    for width in [60u16, 80, 100, 120, 200] {
        s.size = (width, 60);
        s.view.detail = None;
        s.reconcile();
        // The row of the app: its CPU, its memory and, where the table
        // counts them, its processes.
        let frame = render(&s).0;
        let lines: Vec<_> = frame.split("\r\n").collect();
        let head = lines
            .iter()
            .find(|l| l.starts_with("AGENT PROVIDER"))
            .unwrap();
        let app = lines.iter().find(|l| l.contains("Claude app")).unwrap();
        let own = lines.iter().find(|l| l.contains(CLAUDE)).unwrap();
        for (name, held) in [("CPU", "100.9%"), ("RSS", "6792MiB")] {
            assert_eq!(figure(app, end(head, name)), held, "{width}\n{frame}");
            assert!(!figure(own, end(head, name)).is_empty(), "{width}\n{frame}");
        }
        match head.contains("PROCS") {
            true => assert_eq!(figure(app, end(head, "PROCS")), "41", "{frame}"),
            false => assert!(app.contains("Claude app  41 processes  "), "{frame}"),
        }
        // The page of the details: one row for a process, none wrapped.
        open(&mut s, provider());
        let page = render(&s).0;
        let lines: Vec<_> = page.split("\r\n").collect();
        let at = lines.iter().position(|l| l.starts_with("PROCESS "));
        let at = at.unwrap_or_else(|| panic!("{width}\n{page}"));
        let data = s.view.procs.table.as_ref().unwrap();
        let whole = data.lines(usize::from(width) - 1);
        assert_eq!(lines[at..at + whole.len()], whole, "{width}");
        for name in ["CPU", "RSS"] {
            let end = end(lines[at], name);
            let column = if name == "CPU" { CPU } else { CPU + 1 };
            for (line, row) in lines[at + 1..].iter().zip(&data.rows) {
                assert_eq!(figure(line, end), row.cells[column], "{width} {line}");
            }
        }
        assert!(lines[at + 1].starts_with("44 processes "), "{page}");
        assert!(whole.iter().all(|l| l.chars().count() < usize::from(width)));
        assert!(!page.contains("pid ") && !page.contains("rss "), "{page}");
    }
}

#[test]
fn a_narrow_window_has_whole_columns_and_fewer_of_them() {
    let mut s = crowd(6);
    open(&mut s, provider());
    let table = s.view.procs.table.clone().unwrap();
    let names = table.heads;
    let mut left = Vec::new();
    for room in (30..=140).rev() {
        let sizes = table.columns(room);
        let head = table.head(&sizes);
        let shown: Vec<_> = (0..8).filter(|c| sizes[*c] > 0).collect();
        // A column is there with its whole name, or it is not there.
        for (column, name) in names.iter().enumerate() {
            let there = shown.contains(&column);
            assert_eq!(head.contains(name), there, "{room} {head}");
        }
        for column in (0..8).filter(|c| !shown.contains(c)) {
            if !left.contains(&column) {
                left.push(column);
            }
        }
        for line in table.lines(room) {
            assert!(line.chars().count() <= room, "{room} {line}");
        }
    }
    // The task and the folder first, then threads, age, what it is, PID.
    assert_eq!(left, [PLACE, THREADS, THREADS + 1, WHAT, PID]);
    assert!(table.columns(30)[PROCESS] > 0 && table.columns(30)[CPU..CPU + 2] == [7, 9]);
}
