// SPDX-License-Identifier: BSD-3-Clause
//! The processes of a row as a table: every figure stands under its heading,
//! in cells that no figure and no other row can move. A narrow place has
//! fewer columns, never a shorter figure.
use super::canvas::{cells, width};

/// The columns, in the order they stand in.
pub const PROCESS: usize = 0;
pub const WHAT: usize = 1;
/// The CPU, and behind it the memory.
pub const CPU: usize = 2;
pub const THREADS: usize = 4;
pub const AGE: usize = 5;
pub const PID: usize = 6;
/// The task and the folder, which take what is left of the line.
pub const PLACE: usize = 7;

/// The cells of each column but the last: the longest figure has room in its
/// own, so a shorter one changes nothing.
const SIZES: [usize; 8] = [14, 18, 7, 9, 7, 7, 7, 0];
/// The least the last column has before it leaves, which its name needs,
/// and the most it takes.
const LEAST: usize = 12;
const MOST: usize = 120;
/// Between two columns.
const GAP: usize = 2;
/// The columns that leave a narrow place as a whole, the first one first.
/// The process, its CPU and its memory stay.
const LEAVE: [usize; 5] = [PLACE, THREADS, AGE, WHAT, PID];

/// What a row is: the colours tell them apart, the columns are the same.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    /// All of them together.
    Sum,
    #[default]
    Process,
    /// Those that are alike and use nothing, as one.
    Idle,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub kind: Kind,
    /// What stands in each column; nothing where it has none.
    pub cells: [String; 8],
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Table {
    /// What each column is called; a column without a name is not there.
    pub heads: [&'static str; 8],
    /// The sum first.
    pub rows: Vec<Row>,
}

/// `text` in at most `room` cells, with a sign where it was cut.
fn clip(text: &str, room: usize) -> String {
    if width(text) <= room {
        return text.to_owned();
    }
    let mut kept = String::new();
    let mut used = 1;
    for c in text.chars() {
        used += cells(c);
        if used > room {
            break;
        }
        kept.push(c);
    }
    if room > 0 {
        kept.push('…');
    }
    kept
}

impl Table {
    /// The cells of each column in a place of `room` cells; none for a column
    /// that has left. Only the room decides, not what stands in the rows,
    /// but for a figure longer than any that is expected.
    pub fn columns(&self, room: usize) -> [usize; 8] {
        let mut sizes = SIZES;
        // A figure that long is rare: its column grows rather than cut it.
        for (column, size) in sizes.iter_mut().enumerate().take(PID + 1).skip(CPU) {
            let longest = self.rows.iter().map(|r| width(&r.cells[column])).max();
            *size = (*size).max(longest.unwrap_or(0));
        }
        sizes[PLACE] = LEAST;
        for (size, head) in sizes.iter_mut().zip(self.heads) {
            if head.is_empty() {
                *size = 0;
            }
        }
        let used = |sizes: &[usize; 8]| {
            let shown = sizes.iter().filter(|size| **size > 0);
            (shown.clone().sum::<usize>() + GAP * shown.count()).saturating_sub(GAP)
        };
        for column in LEAVE {
            if used(&sizes) <= room {
                break;
            }
            sizes[column] = 0;
        }
        if sizes[PLACE] > 0 {
            sizes[PLACE] = (room - (used(&sizes) - LEAST)).min(MOST);
        }
        // Narrower than the three that stay: the name gives way.
        let over = used(&sizes).saturating_sub(room);
        sizes[PROCESS] = sizes[PROCESS].saturating_sub(over).max(4);
        sizes
    }

    fn line(texts: [&str; 8], sizes: &[usize; 8]) -> String {
        let mut line = String::new();
        for (i, (text, &size)) in texts.into_iter().zip(sizes).enumerate() {
            if size == 0 {
                continue;
            }
            if !line.is_empty() {
                line.push_str(&" ".repeat(GAP));
            }
            let text = clip(text, size);
            let pad = " ".repeat(size - width(&text));
            match i {
                // Figures stand under each other by their ends.
                CPU..=PID => line = line + &pad + &text,
                PLACE => line.push_str(&text),
                _ => line = line + &text + &pad,
            }
        }
        line.trim_end().to_owned()
    }

    /// The names of the columns.
    pub fn head(&self, sizes: &[usize; 8]) -> String {
        Self::line(self.heads, sizes)
    }

    /// A row in a place of `room` cells. Where the column has left that says
    /// which key opens the row of the idle ones, it is said behind that row's
    /// figures: that row has no number of its own there.
    pub fn row(&self, row: &Row, sizes: &[usize; 8], room: usize) -> String {
        let line = Self::line(row.cells.each_ref().map(String::as_str), sizes);
        let how = &row.cells[WHAT];
        let fits = width(&line) + GAP + width(how) <= room;
        match row.kind == Kind::Idle && sizes[WHAT] == 0 && fits {
            true => format!("{line}{}{how}", " ".repeat(GAP)),
            false => line,
        }
    }

    /// The heading and every row, for a place of `room` cells.
    pub fn lines(&self, room: usize) -> Vec<String> {
        let sizes = self.columns(room);
        let rows = self.rows.iter().map(|row| self.row(row, &sizes, room));
        std::iter::once(self.head(&sizes)).chain(rows).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADS: [&str; 8] = [
        "Process",
        "What it is",
        "CPU",
        "Memory",
        "Threads",
        "Age",
        "PID",
        "Task, folder",
    ];

    fn table(rows: &[[&str; 8]]) -> Table {
        let row = |cells: &[&str; 8]| Row {
            kind: match cells[WHAT] {
                "Space opens" => Kind::Idle,
                _ => Kind::Process,
            },
            cells: cells.map(str::to_owned),
        };
        Table {
            heads: HEADS,
            rows: rows.iter().map(row).collect(),
        }
    }

    /// Short and long names, the least and the most of every figure, none at
    /// all, and letters that take two cells.
    fn mixed() -> Table {
        let long = "T1505 working  a-folder-with-a-name-that-goes-on-and-on-and-on";
        table(&[
            [
                "41 processes",
                "",
                "1600.0%",
                "123.4 GB*",
                "1234567",
                "",
                "",
                "",
            ],
            ["a", "cli", "0.1%", "1 MB", "1", "1s", "1", "-"],
            [
                "a-program-of-a-long-name",
                "helper of-a-long-kind-too",
                "100.0%",
                "0.4 GB",
                "17",
                "99h59m",
                "4194304",
                long,
            ],
            ["世界", "wrapper", "-", "-", "-", "-", "77", "世界の仕事"],
            [
                "3 more, idle",
                "Space opens",
                "0.0%",
                "94 MB",
                "21",
                "",
                "",
                "a helper",
            ],
        ])
    }

    /// The text of a line up to its cell `end`, and what follows.
    fn upto(line: &str, end: usize) -> (&str, &str) {
        let mut used = 0;
        for (at, c) in line.char_indices() {
            if used >= end {
                return line.split_at(at);
            }
            used += cells(c);
        }
        (line, "")
    }

    /// Every figure of every row ends in the cell that its heading ends in.
    #[track_caller]
    fn under(table: &Table, room: usize) {
        let sizes = table.columns(room);
        let head = table.head(&sizes);
        for column in (CPU..=PID).filter(|c| sizes[*c] > 0) {
            let name = table.heads[column];
            let end = width(&head[..head.find(name).unwrap() + name.len()]);
            for row in table.rows.iter().filter(|r| !r.cells[column].is_empty()) {
                let line = table.row(row, &sizes, room);
                let (before, after) = upto(&line, end);
                let figure = format!("  {}", row.cells[column]);
                assert_eq!(width(before), end, "{room} {name}\n{head}\n{line}");
                assert!(before.ends_with(&figure), "{room} {name}\n{head}\n{line}");
                assert!(after.is_empty() || after.starts_with("  "), "{line}");
            }
        }
    }

    #[test]
    fn every_figure_ends_under_its_heading_in_a_place_of_any_width() {
        let table = mixed();
        for room in 0..=300 {
            under(&table, room);
            let lines = table.lines(room);
            assert_eq!(lines.len(), 6);
            // What stays needs 24 cells; a place that has them is not left.
            assert!(
                room < 24 || lines.iter().all(|l| width(l) <= room),
                "{room}"
            );
            // A name is cut, with the sign for it; a figure never.
            let sizes = table.columns(room);
            assert_eq!(sizes[CPU..=CPU + 1], [7, 9], "{room}");
            let long = &lines[3];
            assert!(
                long.starts_with("a-p") && long.contains('…'),
                "{room} {long}"
            );
            assert!(long.contains("  100.0%     0.4 GB"), "{room} {long}");
            assert!(lines[4].starts_with("世界  "), "{room}");
        }
    }

    #[test]
    fn the_columns_leave_as_a_whole_in_their_order() {
        let table = mixed();
        let shown = |room: usize| -> Vec<usize> {
            let sizes = table.columns(room);
            (0..8).filter(|c| sizes[*c] > 0).collect()
        };
        // All eight need 95 cells: 14, 18, 7, 9, 7, 7, 7 and 12, two between.
        let all = [PROCESS, WHAT, CPU, CPU + 1, THREADS, AGE, PID, PLACE];
        for (rooms, gone) in [
            (95..=300, &[][..]),
            (81..=94, &[PLACE][..]),
            (72..=80, &[PLACE, THREADS][..]),
            (63..=71, &[PLACE, THREADS, AGE][..]),
            (43..=62, &[PLACE, THREADS, AGE, WHAT][..]),
            (0..=42, &[PLACE, THREADS, AGE, WHAT, PID][..]),
        ] {
            let left: Vec<_> = all.into_iter().filter(|c| !gone.contains(c)).collect();
            for room in rooms {
                assert_eq!(shown(room), left, "{room}");
            }
        }
        // The last column takes what is left of the line, to its most.
        assert_eq!(table.columns(95)[PLACE], 12);
        assert_eq!(table.columns(120)[PLACE], 37);
        assert_eq!(table.columns(300)[PLACE], MOST);
        // Under the three that stay the name gives way, never a figure.
        let process = |room: usize| table.columns(room)[PROCESS];
        assert_eq!(
            [process(34), process(33), process(24), process(5)],
            [14, 13, 4, 4]
        );
    }

    #[test]
    fn the_key_that_opens_the_idle_ones_is_said_while_there_is_room_for_it() {
        let table = mixed();
        for room in 0..=300 {
            let idle = table.lines(room).pop().unwrap();
            let said = idle.matches("Space opens").count();
            assert_eq!(said, usize::from(room >= 47), "{room} {idle}");
            // In its column, or behind the figures where that one has left.
            if (47..63).contains(&room) {
                assert!(idle.ends_with("0.0%      94 MB  Space opens"), "{idle}");
            } else if room >= 63 {
                assert!(idle.starts_with("3 more, idle    Space opens  "), "{idle}");
            }
        }
    }

    #[test]
    fn what_stands_in_the_rows_moves_no_column() {
        let few = table(&[["a", "cli", "0.1%", "1 MB", "1", "1s", "1", "-"]]);
        let many = mixed();
        for room in 0..=300 {
            assert_eq!(few.columns(room), many.columns(room), "{room}");
        }
        // A number longer than any that is known has its room all the same.
        let huge = table(&[["a", "cli", "0.1%", "1 MB", "1", "1s", "12345678901", "-"]]);
        assert_eq!(huge.columns(300)[PID], 11);
        under(&huge, 300);
        // A table without one of the columns has the others in their places.
        let mut plain = mixed();
        plain.heads[AGE] = "";
        assert_eq!(plain.columns(300)[AGE], 0);
        under(&plain, 300);
    }
}
