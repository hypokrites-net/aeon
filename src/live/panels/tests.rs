// SPDX-License-Identifier: BSD-3-Clause
use super::canvas::width;
use super::*;

const SIZES: [(usize, usize); 9] = [
    (80, 22),
    (80, 24),
    (81, 25),
    (100, 40),
    (115, 30),
    (116, 24),
    (120, 40),
    (160, 45),
    (200, 60),
];

fn minutes(n: u64) -> Duration {
    Duration::from_secs(60 * n)
}

fn task(name: &str, title: &str, word: &str, mood: Mood) -> Row {
    Row {
        depth: 1,
        name: name.into(),
        title: title.into(),
        agent: "Reef 3 high".into(),
        state: State {
            word: word.into(),
            mood,
        },
        more: "+12 -3 lines".into(),
        processor: Some(0.1),
        memory: Some(1.5e9),
        time: Some(minutes(72)),
        history: (0..40).map(|i| f64::from(i) / 160.).collect(),
        ..Row::default()
    }
}

fn owner(name: &str) -> Row {
    Row {
        kind: RowKind::Provider,
        name: name.into(),
        more: "2 tasks".into(),
        ..Row::default()
    }
}

fn provider(name: &str, left: f64, even: f64) -> Provider {
    Provider {
        name: name.into(),
        left: Some(left),
        money: None,
        even: Some(even),
    }
}

fn meter(name: &'static str, share: f64, traffic: bool) -> Meter {
    let half = |part: f64| Half {
        figure: format!("{:.0}%", 100. * part),
        history: (0..400).map(|_| part).collect(),
    };
    Meter {
        names: [name; 3],
        share: Some(share),
        figure: format!("{:.0}%", 100. * share),
        word: "busy",
        notes: vec!["12.5 of 32 GB".into()],
        halves: [half(share * 0.75), half(share * 0.25)],
        full: 1.,
        traffic,
    }
}

fn writer(name: &str, host: bool, rate: f64) -> Writer {
    Writer {
        host,
        name: name.into(),
        title: "L104".into(),
        state: State {
            word: if rate > 0. { "writing" } else { "idle" }.into(),
            mood: if rate > 0. { Mood::Works } else { Mood::Rests },
        },
        rate,
        records: 17_203,
        bytes: 3e6,
        ago: Some(minutes(2)),
        history: [0.5; 60].into(),
        ..Writer::default()
    }
}

fn item(key: &'static str, word: &str, usable: bool) -> MenuItem {
    MenuItem {
        key,
        word: word.into(),
        usable,
        chosen: false,
    }
}

fn data() -> Data {
    let event = |ago, kind, title: &str, why: &str| Event {
        ago: Duration::from_secs(ago),
        kind,
        task: "L119".into(),
        title: title.into(),
        why: why.into(),
    };
    Data {
        clocks: vec![
            "24 DEC 26  14:32:07 UTC".into(),
            "24 DEC 26  14:32 UTC".into(),
            "14:32 UTC".into(),
        ],
        counts: [("landed 41", 'n'), ("failed 3", 'i'), ("lost 16", 't')]
            .map(|(text, letter)| Count {
                text: text.into(),
                letter,
            })
            .into(),
        computer: Computer {
            grade: Grade {
                letter: "B".into(),
                reason: "memory is short 14% of working time".into(),
                short: Some(0.14),
            },
            meters: vec![
                meter("CPU", 0.62, false),
                meter("Mem", 0.91, false),
                meter("Disk", 0.1, false),
                meter("Net", 0.2, true),
            ],
            step: Duration::from_secs(1),
        },
        providers: vec![
            provider("Halcyon", 0.62, 0.54),
            provider("Northwind", 0.31, 0.43),
            provider("Quill", 0.18, 0.24),
        ],
        rows: vec![
            owner("Halcyon"),
            task("L104", "parser rewrite", "running", Mood::Works),
            task("L118", "日本語 docs", "idle", Mood::Rests),
            owner("Northwind"),
            task("L109", "map tiles", "stalled", Mood::Bad),
        ],
        row: Some(1),
        none: "No agent runs.",
        events: vec![
            event(42, Kind::Finished, "table export", ""),
            event(760, Kind::Struck, "font loader", "changed another task"),
            event(9000, Kind::Flagged, "map tiles", "no output"),
            event(90_000, Kind::Failed, "日本語 docs", "3 tests"),
        ],
        writers: vec![
            writer("desk", true, 3.2),
            writer("Reef", false, 3.2),
            writer("Kelp", false, 0.),
        ],
        ledger: vec!["1 host · 3.2/min · 10 MB".into()],
        sorts: ["fixed", "usual", "cpu", "time", "last"].map(String::from),
        menu: vec![
            item("F1", "Help", true),
            item("F3", "Actions", false),
            item("+/-", "1000ms", true),
            item("Enter", "Details", true),
            item("F10", "Quit", true),
        ],
        aside: 2,
        shown: [true, true, true, true, false],
        ..Data::default()
    }
}

fn inspected() -> Inspected {
    Inspected {
        what: "task".into(),
        at: "2 of 4".into(),
        name: "L119".into(),
        title: "font loader".into(),
        state: Some(("× struck".into(), Ink::WARN, "12m ago".into())),
        why: "It changed a file of another task.".into(),
        facts: vec![("Tokens", "184k in, 21k out".into())],
        last: "It is done, and every word of this message is on the screen.".into(),
        steps: (0..40)
            .map(|i| Step {
                ago: format!("{i}m"),
                text: format!("step {i}"),
                ..Step::default()
            })
            .collect(),
        more: vec!["PID 4711".into()],
        ..Inspected::default()
    }
}

/// Without colours.
fn shown(data: &Data, size: (usize, usize)) -> Vec<String> {
    let plain = |row: &String| {
        let mut parts = row.split('\x1b');
        let mut text = parts.next().unwrap_or_default().to_owned();
        for part in parts {
            text.push_str(part.split_once('m').unwrap().1);
        }
        text
    };
    render(data, size, Depth::None)
        .rows
        .iter()
        .map(plain)
        .collect()
}

fn has(rows: &[String], text: &str) -> bool {
    rows.iter().any(|row| row.contains(text))
}

/// The character in this cell; a wide one stands in its first.
fn cell(row: &str, x: usize) -> char {
    let mut at = 0;
    for c in row.chars() {
        if at == x {
            return c;
        }
        at += canvas::cells(c);
    }
    '\0'
}

/// Every frame on the screen, from its corners; panics if one is open.
fn frames(rows: &[String]) -> usize {
    let mut count = 0;
    for y in 0..rows.len() {
        for x in 0..width(&rows[y]) {
            if cell(&rows[y], x) != '╭' {
                continue;
            }
            let right = (x..width(&rows[y])).find(|&x| cell(&rows[y], x) == '╮');
            let right = right.expect("an upper right corner");
            let foot = (y + 1..rows.len())
                .find(|&y| cell(&rows[y], x) != '│')
                .unwrap();
            assert_eq!(cell(&rows[foot], x), '╰', "{}", rows[foot]);
            assert_eq!(cell(&rows[foot], right), '╯', "{}", rows[foot]);
            for row in &rows[y + 1..foot] {
                assert!(matches!(cell(row, right), '│' | '╥' | '║' | '╨'), "{row}");
            }
            count += 1;
        }
    }
    count
}

/// The cell, counted from 1, where `text` begins.
fn find(rows: &[String], text: &str) -> (u16, u16) {
    let y = rows
        .iter()
        .position(|r| r.contains(text))
        .unwrap_or_else(|| panic!("no {text}"));
    let x = width(rows[y].split(text).next().unwrap());
    (x as u16 + 1, y as u16 + 1)
}

#[test]
fn every_row_is_as_wide_as_the_screen_and_every_frame_is_closed() {
    for size in SIZES {
        for hidden in 0..32 {
            let mut data = data();
            data.shown = [0, 1, 2, 3, 4].map(|i| hidden >> i & 1 == 0);
            for open in [false, true] {
                data.inspected = open.then(inspected);
                let rows = shown(&data, size);
                assert_eq!(rows.len(), size.1);
                for row in &rows {
                    assert_eq!(width(row), size.0, "{size:?} {hidden:05b} {row}");
                }
                let count = frames(&rows);
                if !open {
                    let want = data.shown.iter().filter(|on| **on).count();
                    // The graphs leave a low screen for the ledger.
                    let low = size.0 < 116 && size.1 < 42 && data.shown[3] && data.shown[4];
                    let want = want - usize::from(low && data.shown[0] && data.shown[2]);
                    assert_eq!(count, want, "{size:?} {hidden:05b}");
                }
                assert!(count >= usize::from(open));
            }
        }
    }
}

#[test]
fn both_columns_are_equally_wide() {
    for size in SIZES.into_iter().filter(|s| s.0 >= 116) {
        let rows = shown(&data(), size);
        let (providers, _) = find(&rows, "agents and tasks");
        let (events, _) = find(&rows, "events");
        let (left, right) = (providers.min(events), providers.max(events));
        assert!(
            (right - left).abs_diff(size.0 as u16 / 2) <= 1,
            "{size:?} {left} {right}"
        );
    }
}

#[test]
fn all_hidden_says_which_keys_bring_them_back() {
    let mut data = data();
    data.shown = [false; 5];
    assert!(has(&shown(&data, (80, 24)), "Every panel is hidden"));
}

#[test]
fn a_provider_has_one_line_with_its_pace_and_no_graph() {
    let rows = shown(&data(), (120, 40));
    let bars: Vec<_> = rows.iter().filter(|r| r.contains('┃')).collect();
    assert_eq!(bars.len(), 3);
    for (row, (left, even)) in bars.iter().zip([(0.62, 0.54), (0.31, 0.43), (0.18, 0.24)]) {
        let from = row.find(['━', '┃']).unwrap();
        let bar = row[from..].chars().take_while(|c| "━┃─".contains(*c));
        let bar: Vec<char> = bar.collect();
        let cells = bar.len() as f64;
        let mark = bar.iter().position(|c| *c == '┃').unwrap() as f64;
        let full = bar.iter().filter(|c| **c == '━').count() as f64 + f64::from(left > even);
        assert!((full - left * cells).abs() <= 1., "{row}");
        assert!((mark - even * cells).abs() <= 1., "{row}");
    }
    for words in ["8% spare", "12% short", "6% short"] {
        assert!(has(&rows, words), "{words}");
    }
    let ys: Vec<_> = ["8% spare", "12% short", "6% short"]
        .map(|w| find(&rows, w).1)
        .into();
    assert!(ys.windows(2).all(|y| y[1] == y[0] + 1), "{ys:?}");
}

#[test]
fn the_inspector_takes_the_providers_place_and_the_events_stay() {
    for size in SIZES.into_iter().filter(|s| s.0 >= 116 && s.1 >= 40) {
        let mut data = data();
        (data.panel, data.row, data.event) = (Panel::Events, None, Some(1));
        data.inspected = Some(inspected());
        let rows = shown(&data, size);
        assert!(!has(&rows, "8% spare"), "{size:?}");
        for text in [
            "× struck",
            "It changed a file of another task.",
            "184k in, 21k out",
            "Last message",
            "table export",
            "J K scroll",
            "task 2 of 4",
        ] {
            assert!(has(&rows, text), "{size:?} {text}\n{}", rows.join("\n"));
        }
        // Above the events.
        assert!(find(&rows, "Last message").1 < find(&rows, "table export").1);
    }
}

#[test]
fn the_inspector_scrolls_to_its_last_line_and_no_further() {
    for size in SIZES {
        let mut data = data();
        (data.inspected, data.offset) = (Some(inspected()), 0);
        assert!(!has(&shown(&data, size), "PID 4711"), "{size:?}");
        data.offset = 5000;
        let end = render(&data, size, Depth::None).offset;
        assert!(end > 0 && end < 100);
        data.offset = end;
        assert!(has(&shown(&data, size), "PID 4711"), "{size:?}");
    }
}

#[test]
fn a_long_list_keeps_the_selected_row_on_the_screen() {
    for size in SIZES {
        for on in [0, 40, 99] {
            let mut data = data();
            data.rows = (0..100)
                .map(|i| task(&format!("N{i}"), "", "running", Mood::Works))
                .collect();
            data.events = (0..100)
                .map(|i| Event {
                    task: format!("E{i}"),
                    ..Event::default()
                })
                .collect();
            data.row = Some(on);
            let one = |rows: &[String], name: String| {
                let marked: Vec<_> = rows.iter().filter(|r| r.contains('▸')).collect();
                assert_eq!(marked.len(), 1, "{size:?} {name}");
                assert!(marked[0].contains(&name), "{size:?} {name}");
            };
            one(&shown(&data, size), format!("N{on} "));
            (data.row, data.event, data.panel) = (None, Some(on), Panel::Events);
            one(&shown(&data, size), format!("E{on} "));
        }
    }
}

/// The dots in each row of a graph's last column.
fn dots(meter: &Meter, h: usize) -> Vec<u32> {
    let mut c = canvas::Canvas::new(3, h);
    draw::mirrored(&mut c, Rect::new(0, 0, 3, h), meter);
    let rows = c.rows(&THEMES[0], Depth::None);
    let last = |row: String| {
        let mut signs = row.chars().filter(|c| ('\u{2800}'..'\u{2900}').contains(c));
        signs
            .next_back()
            .map_or(0, |c| (u32::from(c) - 0x2800).count_ones() / 2)
    };
    rows.into_iter().map(last).collect()
}

#[test]
fn a_graph_grows_from_its_middle_to_both_sides() {
    let mut m = meter("CPU", 0., false);
    let mut set = |up: f64, down: f64| {
        for (half, v) in m.halves.iter_mut().zip([up, down]) {
            half.history = [v; 6].into();
        }
        dots(&m, 4)
    };
    assert_eq!(set(1., 1.), [4, 4, 4, 4]);
    assert_eq!(set(0.5, 0.25), [0, 4, 2, 0]);
    // What was read as nothing is still a dot.
    assert_eq!(set(0., 1.), [0, 1, 4, 4]);
    m.halves[0].history.clear();
    m.halves[1].history.clear();
    assert_eq!(dots(&m, 4), [0; 4]);
}

#[test]
fn the_menu_ends_in_the_delay_enter_and_quit() {
    for size in SIZES {
        let mut data = data();
        let rows = shown(&data, size);
        let last = rows.last().unwrap().trim_end();
        assert!(
            last.starts_with(" F1 Help · F3 Actions  ")
                && last.ends_with("  +/- 1000ms · Enter Details · F10 Quit"),
            "{last}"
        );
        let screen = render(&data, size, Depth::None);
        let y = size.1 as u16;
        let x = |text: &str| find(&rows[size.1 - 1..], text).0;
        // Every item is hit by its place in the list, the delay as a whole.
        assert_eq!(screen.at(x("+/-"), y), Some(Hit::Menu(2)));
        assert_eq!(screen.at(x("1000ms"), y), Some(Hit::Menu(2)));
        assert_eq!(screen.at(x("Enter"), y), Some(Hit::Menu(3)));
        assert_eq!(screen.at(x("F10"), y), Some(Hit::Menu(4)));
        assert_eq!(screen.at(x("F1 "), y), Some(Hit::Menu(0)));
        assert_eq!(screen.at(x("F3 "), y), Some(Hit::Menu(1)));
        // A sentence in its place while a window has every key.
        data.foot = "Enter Save  Esc Cancel".into();
        let rows = shown(&data, size);
        assert_eq!(rows.last().unwrap().trim(), "Enter Save  Esc Cancel");
        // The open menu above it: its title, its items, what they are for.
        data.foot.clear();
        data.second = Some(Second {
            title: "Priority",
            items: vec![item("", "High", true), item("", "Low", true)],
            subject: "L104 by Halcyon".into(),
            ..Second::default()
        });
        let rows = shown(&data, size);
        let line = rows[size.1 - 2].trim();
        assert_eq!(line, "Priority  High   Low   L104 by Halcyon");
        let screen = render(&data, size, Depth::None);
        let x = find(&rows[size.1 - 2..], "Low").0;
        assert_eq!(screen.at(x, y - 1), Some(Hit::Second(1)));
    }
}

#[test]
fn a_click_hits_the_row_it_shows() {
    let data = data();
    let size = (160, 45);
    let rows = shown(&data, size);
    let screen = render(&data, size, Depth::None);
    let hit = |text: &str| {
        let (x, y) = find(&rows, text);
        screen.at(x, y)
    };
    assert_eq!(hit("parser rewrite"), Some(Hit::Row(1)));
    assert_eq!(hit("font loader"), Some(Hit::Event(1)));
    assert_eq!(hit("12% short"), Some(Hit::Provider(1)));
    assert_eq!(hit("< cpu >"), Some(Hit::Sort(Panel::Agents, false)));
    let (x, y) = find(&rows, "< cpu >");
    assert_eq!(screen.at(x + 6, y), Some(Hit::Sort(Panel::Agents, true)));
    assert_eq!(hit("events"), Some(Hit::Panel(Panel::Events)));
    assert_eq!(screen.at(0, 0), None);
}

#[test]
fn a_question_stands_over_the_menu_and_a_window_over_the_panels() {
    let mut data = data();
    data.said = vec!["End task L104 now? y/n".into()];
    let rows = shown(&data, (80, 24));
    assert!(rows[22].contains("End task L104 now? y/n"));
    assert!(rows[23].contains("+/- 1000ms"), "the first line stays");
    // An open menu makes room for a question about it, and for nothing else.
    data.second = Some(Second {
        title: "Priority",
        ..Second::default()
    });
    for beside in [false, true] {
        data.beside = beside;
        let rows = shown(&data, (80, 24));
        let at = if beside { 21 } else { 22 };
        assert!(rows[at].contains("End task L104 now? y/n"), "{rows:#?}");
        assert_eq!(rows[22].contains("Priority"), beside);
        assert!(rows[23].contains("+/- 1000ms"));
    }
    (data.second, data.beside) = (None, false);
    data.said.clear();
    let lines = (0..90).map(|i| format!("k{i}  help {i}")).collect();
    data.window = Some(Window {
        title: "keys".into(),
        lines,
        at: 500,
        ..Window::default()
    });
    let rows = shown(&data, (80, 24));
    assert!(has(&rows, "help 89") && !has(&rows, "help 3 "));
    let hits = render(&data, (80, 24), Depth::None).hits;
    let menu = hits.iter().filter(|(at, _)| at.y == 23);
    assert!(menu.clone().count() > 0);
    assert!(menu.clone().all(|(_, hit)| matches!(hit, Hit::Menu(_))));
    let rest: Vec<_> = hits.iter().filter(|(at, _)| at.y != 23).collect();
    assert!(matches!(rest[..], [(_, Hit::Window)]), "only the window");
}

#[test]
fn what_a_colour_says_a_sign_or_a_word_says_too() {
    let rows = shown(&data(), (200, 60));
    for text in [
        "● running",
        "○ idle",
        "▲ stalled",
        "✓ finished",
        "× struck",
        "! flagged",
    ] {
        assert!(has(&rows, text), "{text}");
    }
    assert!(has(&rows, "× failed") && has(&rows, "▲ agents") && has(&rows, "▼ all else"));
}

#[test]
fn the_lines_of_the_table_stand_under_their_rows_and_never_break_off() {
    let row = |depth: usize, last: bool, name: &str| Row {
        kind: RowKind::Task,
        depth,
        last,
        name: name.into(),
        ..Row::default()
    };
    let mut data = data();
    data.rows = vec![
        owner("Halcyon"),
        row(1, false, "L1"),
        row(2, false, "L2"),
        row(2, true, "L3"),
        row(1, true, "L4"),
        row(2, true, "L5"),
        owner("Quill"),
    ];
    data.row = None;
    let mut tree = |alone: bool, n: usize| -> Vec<String> {
        data.shown = [!alone, !alone, true, !alone, false];
        let rows = shown(&data, (120, 40));
        let from = rows.iter().position(|r| r.starts_with("│   Halcyon"));
        let from = from.unwrap();
        let cut = |r: &String| r.chars().skip(4).take(9).collect::<String>();
        let rows = rows[from..from + n].iter().map(cut);
        rows.map(|r| r.trim_end().to_owned()).collect()
    };
    let tall = [
        "Halcyon",
        "├ L1",
        "│ │",
        "│ ├ L2",
        "│ │",
        "│ └ L3",
        "│",
        "└ L4",
        "  │",
        "  └ L5",
        "",
        "Quill",
    ];
    assert_eq!(tree(true, 12), tall);
    let narrow = [
        "Halcyon", "├L1", "││", "│├L2", "││", "│└L3", "│", "└L4", " │", " └L5", "", "Quill",
    ];
    assert_eq!(tree(false, 12), narrow);
}

#[test]
fn a_nested_tasks_whole_number_shows() {
    let mut data = data();
    let nested = |depth: usize, name: &str| Row {
        depth,
        ..task(name, "font cache", "running", Mood::Works)
    };
    data.rows = vec![
        owner("Halcyon"),
        nested(1, "TASK"),
        nested(2, "L20481b"),
        nested(3, "L20482s"),
    ];
    data.row = None;
    for size in [(80, 24), (120, 40), (160, 45), (240, 60)] {
        let rows = shown(&data, size);
        for text in ["L20481b ", "L20482s ", "● running"] {
            assert!(has(&rows, text), "{size:?} {text}\n{}", rows.join("\n"));
        }
    }
    // What is no number does not push the rest away.
    data.rows.push(nested(1, &"x".repeat(60)));
    let rows = shown(&data, (120, 40));
    assert!(has(&rows, "● running") && has(&rows, "xxx…"));
}

#[test]
fn the_ledger_stands_under_the_events_with_its_hosts_and_their_agents() {
    for size in [(80, 24), (120, 40), (160, 45), (200, 60)] {
        let mut data = data();
        data.shown[4] = true;
        (data.panel, data.row, data.writer) = (Panel::Ledger, None, Some(1));
        let rows = shown(&data, size);
        let writes = if size.0 < 116 {
            "●    3.2"
        } else {
            "● writing"
        };
        for text in ["  Host", "├ Reef", writes, "17.2k", "3 MB", "3.2"] {
            assert!(has(&rows, text), "{size:?} {text}\n{}", rows.join("\n"));
        }
        let (x, y) = find(&rows, "  Host");
        assert!(y > find(&rows, "42s ago").1);
        let screen = render(&data, size, Depth::None);
        assert_eq!(screen.at(x + 4, y + 1), Some(Hit::Writer(0)));
        assert!(rows[usize::from(y) + 1].contains('▸'));
    }
}

#[test]
fn a_thumb_on_the_frame_shows_where_in_a_longer_list_one_is() {
    let thumb = |on: usize, count: usize| {
        let mut data = data();
        data.events = (0..count).map(|_| Event::default()).collect();
        (data.row, data.event, data.panel) = (None, Some(on), Panel::Events);
        let rows = shown(&data, (120, 40));
        let from = usize::from(find(&rows, "events").1);
        let side = rows[from..39].iter().map(|r| cell(r, 119));
        let side: String = side.take_while(|c| *c != '╯').collect();
        let thumb = side.trim_end_matches('│');
        let bar = thumb.trim_start_matches('│');
        if !bar.is_empty() {
            let sides = "║".repeat(width(bar) - 2);
            assert_eq!(bar, format!("╥{sides}╨"), "the line opens to a box");
        }
        (width(thumb) - width(bar)..width(thumb)).collect::<Vec<_>>()
    };
    assert_eq!(thumb(0, 4), [0; 0], "all of them show");
    let top = thumb(0, 100);
    let end = thumb(99, 100);
    let middle = thumb(60, 100);
    assert_eq!(top[0], 0);
    assert!(top.len() > 2 && top.len() == end.len());
    assert!(middle[0] > 0 && middle[0] < end[0]);
}

#[test]
fn every_panel_has_a_thumb_only_when_its_list_is_longer_than_it() {
    let count = |data: &Data| {
        let rows = shown(data, (120, 40));
        rows.iter().map(|r| r.matches('╥').count()).sum::<usize>()
    };
    let mut few = data();
    few.shown[4] = true;
    assert_eq!(count(&few), 0);
    few.providers = (0..40).map(|_| provider("Quill", 0.5, 0.5)).collect();
    let one = count(&few);
    assert!(one > 0);
    few.writers = (0..40).map(|_| Writer::default()).collect();
    let two = count(&few);
    assert!(two > one);
    few.rows = (0..60).map(|_| Row::default()).collect();
    assert!(count(&few) > two);
}

#[test]
fn money_has_a_bar_of_what_is_left_and_no_mark() {
    let mut data = data();
    let provider = |left| Provider {
        name: "Marlin".into(),
        money: Some("$30.00".into()),
        left,
        even: None,
    };
    data.providers = vec![provider(Some(0.75)), provider(None)];
    let rows = shown(&data, (160, 45));
    let lines: Vec<_> = rows.iter().filter(|r| r.contains("Marlin")).collect();
    let count = |sign: char| lines[0].matches(sign).count();
    let (full, free) = (count('━'), count('─'));
    assert!((free * 4).abs_diff(full + free) <= 3, "{full} {free}");
    assert!(lines[0].contains("75% left") && lines[0].contains("$30.00"));
    assert!(!lines[0].contains('┃'));
    assert!(lines[1].contains("paid in: not known") && !lines[1].contains('━'));
}

/// Hypothesis: a panel stands where the window's size and the user put it, and
/// nothing that a reading brings moves a border. Each list grows and shrinks,
/// the texts get long, and every frame has to stand as before.
#[test]
fn no_border_moves_by_what_the_panels_say() {
    let frames = |data: &Data, size| -> Vec<Rect> {
        let (_, hits, _) = draw::screen(data, size);
        let whole = Panel::ALL.map(|panel| {
            let own = |(_, hit): &&(Rect, Hit)| matches!(hit, Hit::Panel(p) if *p == panel);
            hits.iter().rev().find(own).map(|(r, _)| *r)
        });
        whole.into_iter().flatten().collect()
    };
    for size in SIZES {
        for hidden in 0..=5 {
            let mut before = data();
            before.shown = [0, 1, 2, 3, 4].map(|i| i + 1 != hidden);
            let still = frames(&before, size);
            assert!(still.len() + 2 > before.shown.iter().filter(|on| **on).count());
            for n in [0, 1, 2, 7, 40] {
                let mut now = data();
                now.shown = before.shown;
                let long = "a title that goes on and on ".repeat(n);
                now.rows = (0..n)
                    .map(|i| task(&format!("T{i}"), &long, "busy", Mood::Works))
                    .collect();
                now.rows.insert(0, owner("Reef"));
                now.providers = (0..n)
                    .map(|i| provider(&format!("P{i}"), 0.5, 0.4))
                    .collect();
                now.events.truncate(n);
                now.writers.truncate(n);
                now.computer.grade.reason = long.clone();
                assert_eq!(frames(&now, size), still, "{size:?} {hidden} {n}");
            }
        }
    }
}
