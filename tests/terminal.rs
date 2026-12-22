// SPDX-License-Identifier: BSD-3-Clause
use aeon::terminal::{Action, Key, Layout, Pane, View};
use aeon::{
    Agent, CpuTicks, Entry, Frame, HostSample, ProcessSample, Protocol, Reducer, Snapshot,
    SocketRow,
};
use std::time::Duration;

fn fixture() -> Frame {
    let mut reducer = Reducer::default();
    let sample = |time: u64| Snapshot {
        monotonic: Duration::from_secs(time),
        process_ticks_per_second: 100,
        host: HostSample {
            non_idle: Some(time * 42),
            total: Some(time * 100),
            logical_cpus: 4,
        },
        processes: [
            (
                7,
                ProcessSample {
                    entry: Some(Entry::Native(Agent::Codex)),
                    cpu: Some(CpuTicks {
                        user: time * 100,
                        system: 0,
                    }),
                    resident_bytes: Some(8192),
                    open_resources: Some(86),
                    sockets: Some(vec![SocketRow {
                        id: Some(9),
                        protocol: Protocol::Tcp,
                        local: "127.0.0.1:9000".parse().unwrap(),
                        remote: Some("192.0.2.1:443".parse().unwrap()),
                        state: Some("established".into()),
                    }]),
                    ..Default::default()
                },
            ),
            (
                8,
                ProcessSample {
                    entry: Some(Entry::Native(Agent::Grok)),
                    resident_bytes: Some(9000),
                    ..Default::default()
                },
            ),
            (
                9,
                ProcessSample {
                    parent: Some(7),
                    cpu: Some(CpuTicks { user: 0, system: 0 }),
                    sockets: Some(vec![]),
                    ..Default::default()
                },
            ),
        ]
        .into(),
        ..Default::default()
    };
    reducer.reduce(sample(1));
    reducer.reduce(sample(2))
}

#[test]
fn seven_panes_share_one_frame() {
    let f = fixture();
    let screen = View::default().render(&f, 96, 14);
    assert!(screen.rows[0].contains("Aeon baseline"));
    let r = &screen.rows;
    assert!(r[1].starts_with(" CPU"));
    assert!(r[1].contains(" Memory"));
    assert!(r[1].ends_with(&format!("{:<32}", " Network")));
    assert!(r[2].contains("rss 8192 [1/2] B"));
    assert!(r[2].contains("host 42.0%"));
    assert!(r[2].contains("sockets 1 sent — recv —"));
    assert!(r[3].contains("tree 25.0% cores 1.00"));
    assert!(r[3].contains("TCP 127.0.0.1:9000 -> 192.0.2"));
    assert!(r[4].contains("established owner 7"));
    assert!(r[5].starts_with(">Agents"));
    assert!(r[6].starts_with(">Codex #7"));
    assert!(r[6].contains("RSS 8192 [1/2] B"));
    for s in ["FDs", "Lines", "Context"] {
        assert!(r[11].contains(s));
    }
    for s in ["open 86 [1/2]", "tree —   branch —", "context —"] {
        assert!(r[12].contains(s));
    }
    for s in ["writes —", "landed today —", "in —   out —"] {
        assert!(r[13].contains(s));
    }
}

#[test]
fn resize_boundaries_and_tab_cycle() {
    let f = fixture();
    let mut v = View::default();
    for (w, h, layout) in [
        (96, 14, Layout::Wide),
        (80, 14, Layout::Wide),
        (79, 14, Layout::Tabs),
        (96, 13, Layout::Tabs),
        (40, 5, Layout::Tabs),
        (39, 5, Layout::List),
        (96, 4, Layout::List),
        (20, 1, Layout::List),
    ] {
        v.key(&f, Key::Down);
        v.key(&f, Key::Down);
        assert!(v.render(&f, w, h).rows.join("").contains(">Grok #8"));
        for (pane, name) in [
            (Pane::Cpu, "CPU"),
            (Pane::Memory, "Memory"),
            (Pane::Network, "Network"),
            (Pane::Fds, "FDs"),
            (Pane::Lines, "Lines"),
            (Pane::Context, "Context"),
            (Pane::Agents, "Agents"),
        ] {
            v.key(&f, Key::Tab);
            assert_eq!(v.focus(), pane);
            let screen = v.render(&f, w, h);
            assert_eq!(screen.layout, layout);
            assert_eq!(screen.rows.len(), h);
            assert!(screen.rows.iter().all(|row| row.chars().count() == w));
            match layout {
                Layout::List => assert!(screen.rows[0].starts_with(name)),
                Layout::Tabs => assert!(screen.rows[1].starts_with(&format!(">{name}"))),
                Layout::Wide => {
                    assert!(screen.rows.iter().any(|r| r.contains(&format!(">{name}"))))
                }
            }
        }
        v.key(&f, Key::Up);
        v.key(&f, Key::Up);
        assert_eq!(v.selected().unwrap().pid, 7);
    }
    assert!(v.render(&f, 0, 0).rows.is_empty());
}

#[test]
fn unknown_is_distinct_from_observed_empty() {
    let mut f = fixture();
    let mut v = View::default();
    v.key(&f, Key::Down);
    let text = v.render(&f, 120, 18).rows.join("\n");
    for s in [
        "tree — [0/1] cores —",
        "sockets — [0/1]",
        "open — [0/1]",
        ">Grok #8",
    ] {
        assert!(text.contains(s), "{text}");
    }
    assert!(!text.contains("192.0.2.1"));
    let t = &mut f.trees.get_mut(&v.selected().unwrap()).unwrap().1;
    t.sockets.value = Some(Default::default());
    assert!(v.render(&f, 120, 18).rows[2].contains("sockets — [0/1]"));
    f.trees
        .get_mut(&v.selected().unwrap())
        .unwrap()
        .1
        .sockets
        .known = 1;
    assert!(v.render(&f, 120, 18).rows[2].contains("sockets 0 "));
    assert!(v.render(&Frame::default(), 96, 14).rows[2].contains("host —"));
    assert_eq!(v.selected(), None);
}

#[test]
fn sort_refresh_filter_and_expand() {
    let mut f = fixture();
    let mut v = View::default();
    for key in [Key::Char('s'), Key::Char('s')] {
        v.key(&f, key);
    }
    let screen = v.render(&f, 100, 15);
    assert!(screen.rows[6].contains("Grok #8"));
    assert!(screen.rows[7].starts_with(">Codex #7"));
    let old = v.selected().unwrap();
    let row = f.trees.remove(&old).unwrap();
    f.trees.insert(aeon::Lifetime { start: 10, ..old }, row);
    v.render(&f, 100, 15);
    assert_eq!(v.selected().unwrap().pid, 8);
    for key in [
        Key::Char('/'),
        Key::Char('q'),
        Key::Backspace,
        Key::Char('C'),
        Key::Enter,
        Key::Enter,
    ] {
        assert_eq!(v.key(&f, key), Action::Redraw);
    }
    let text = v.render(&f, 100, 15).rows.join("\n");
    for s in [
        "Tree 2",
        "Evidence —",
        "History —",
        "Coverage CPU 2/2",
        "PID 9",
    ] {
        assert!(text.contains(s));
    }
    v.key(&f, Key::Esc);
    assert!(!v.render(&f, 100, 15).rows.join("").contains("Grok"));
    v.key(&f, Key::Esc);
    assert!(v.render(&f, 100, 15).rows.join("").contains("Grok"));
    assert_eq!(v.key(&f, Key::Char('d')), Action::RequestDeep);
    assert_eq!(v.key(&f, Key::Char('q')), Action::Quit);
}

#[test]
fn scroll_network_and_reject_hostile_state() {
    let mut f = fixture();
    f.sockets[0].row.state = Some("\x1b[2Jbad\n界".into());
    f.sockets[0].row.local = "[2001:db8::2]:9000".parse().unwrap();
    f.sockets[0].row.remote = Some("[2001:db8::1]:443".parse().unwrap());
    let mut v = View::default();
    for key in [
        Key::Tab,
        Key::Tab,
        Key::Tab,
        Key::Enter,
        Key::Down,
        Key::Down,
        Key::Down,
    ] {
        v.key(&f, key);
    }
    assert_eq!(v.focus(), Pane::Network);
    let r = v.render(&f, 40, 5).rows;
    assert!(r[3].starts_with("— owner 7"));
    assert!(!r.join("").contains("bad"));
    v.key(&f, Key::Up);
    for _ in 0..20 {
        v.key(&f, Key::Right);
    }
    assert!(v.render(&f, 40, 5).rows[3].ends_with(":443"));
    v.key(&f, Key::Left);
    assert!(v.render(&f, 40, 5).rows[3].ends_with(":44"));
    assert_eq!(v.focus(), Pane::Network);
}

#[test]
fn arrows_move_focus_and_enter_expands_any_pane() {
    let f = fixture();
    let mut v = View::default();
    v.key(&f, Key::Right);
    assert_eq!(v.focus(), Pane::Cpu);
    v.key(&f, Key::Left);
    v.key(&f, Key::Left);
    assert_eq!(v.focus(), Pane::Context);
    v.key(&f, Key::Left);
    v.key(&f, Key::Left);
    v.key(&f, Key::Left);
    assert_eq!(v.focus(), Pane::Network);
    v.key(&f, Key::Enter);
    let r = v.render(&f, 100, 16).rows;
    assert_eq!(v.focus(), Pane::Network, "{r:#?}");
    assert!(r[1].starts_with(">Network | FDs"));
    assert!(r[2].starts_with(">Network"), "{r:#?}");
    assert!(r[3].starts_with("sockets 1"), "{r:#?}");
    assert!(!r[2..].join("").contains("host "));
    v.key(&f, Key::Esc);
    let r = v.render(&f, 100, 16).rows;
    assert!(r[1].starts_with(" CPU"));
    assert_eq!(v.key(&f, Key::Char('q')), Action::Quit);
}

#[test]
fn narrow_list_shows_one_agent_per_row() {
    let f = fixture();
    let mut v = View::default();
    v.key(&f, Key::Down);
    let r = v.render(&f, 39, 6).rows;
    assert!(r[0].starts_with("Agents"));
    assert!(r[1].starts_with(" Codex #7"));
    assert!(r[2].starts_with(">Grok #8"));
    assert_eq!(r[3], " ".repeat(39));
    assert!(r.iter().all(|row| row.chars().count() == 39));
    assert_eq!(v.render(&f, 39, 1).rows.len(), 1);
}

#[test]
fn resizing_list_keeps_selected_agent_in_visible_rows() {
    let f = fixture();
    let mut v = View::default();
    v.key(&f, Key::Down);
    for (w, h) in [(usize::MAX, 24), (1, 1), (39, 2), (80, 2), (39, 3)] {
        let screen = v.render(&f, w, h);
        assert_eq!(screen.rows.len(), h);
        assert!(screen.rows.iter().all(|r| r.chars().count() == w.min(4096)));
        if h == 2 || h == 3 {
            assert!(screen.rows[h - 1].starts_with(">Grok #8"));
        }
    }
}

#[test]
fn monochrome_and_keyboard_navigation_through_every_pane() {
    let f = fixture();
    let mut v = View::default();
    for pane in [
        Pane::Cpu,
        Pane::Memory,
        Pane::Network,
        Pane::Fds,
        Pane::Lines,
        Pane::Context,
        Pane::Agents,
    ] {
        v.key(&f, Key::Tab);
        assert_eq!(v.focus(), pane);
        let screen = v.render(&f, 96, 14);
        assert!(screen.rows.iter().all(|row| !row.contains('\u{1b}')));
        assert!(screen.rows.iter().any(|row| row.contains(&format!(
            ">{}",
            match pane {
                Pane::Cpu => "CPU",
                Pane::Memory => "Memory",
                Pane::Network => "Network",
                Pane::Fds => "FDs",
                Pane::Lines => "Lines",
                Pane::Context => "Context",
                Pane::Agents => "Agents",
            }
        ))));
    }
}

#[test]
fn ssh_widths_render_each_monochrome_tab() {
    let f = fixture();
    for width in [40, 60] {
        let mut v = View::default();
        for (name, content) in [
            ("CPU", "host 42.0%"),
            ("Memory", "rss 8192"),
            ("Network", "sockets 1"),
            ("FDs", "open 86"),
            ("Lines", "tree —   branch —"),
            ("Context", "context —"),
            ("Agents", ">Codex #7"),
        ] {
            assert_eq!(v.key(&f, Key::Tab), Action::Redraw);
            let screen = v.render(&f, width, 8);
            assert_eq!(screen.layout, Layout::Tabs);
            let rows = screen.rows;
            assert_eq!(rows.len(), 8);
            for row in &rows {
                assert_eq!(row.chars().count(), width);
                assert!(!row.chars().any(char::is_control));
            }
            assert!(rows[1].starts_with(&format!(">{name} | ")));
            assert_eq!(rows[2].trim_end(), format!(">{name}"));
            assert!(rows[3].starts_with(content), "{:?}", rows[3]);
        }
    }
}

// Agent is a closed enum. Exercise free text where View accepts it.
#[test]
fn hostile_agent_filter_keeps_printable_text_and_clips_to_width() {
    let f = fixture();
    let mut v = View::default();
    for c in "/Co\x1bD\x07e\u{202d}\u{202e}x".chars() {
        v.key(&f, Key::Char(c));
    }
    let rows = v.render(&f, 40, 8).rows;
    assert_eq!(rows[0].trim_end(), "/codex_");
    assert!(rows[3].starts_with(">Codex #7"));
    for _ in 0..200 {
        v.key(&f, Key::Char('z'));
    }
    for width in [40, 60] {
        let rows = v.render(&f, width, 8).rows;
        assert_eq!(rows[0], format!("/codex{}", "z".repeat(width - 6)));
    }
    let rows = v.render(&f, 96, 14).rows;
    assert_eq!(rows[0].trim_end(), format!("/codex{}_", "z".repeat(59)));
}

#[test]
fn network_rejects_each_hostile_label_independently() {
    let mut f = fixture();
    let mut v = View::default();
    for _ in 0..3 {
        v.key(&f, Key::Tab);
    }
    for label in [
        "a\x1b[31mb",
        "a\x07b",
        "a\u{202d}b",
        "a\u{202e}b",
        &"x".repeat(200),
    ] {
        f.sockets[0].row.state = Some(label.into());
        let rows = v.render(&f, 60, 8).rows;
        assert!(rows[5].starts_with("— owner 7"), "{:?}", rows[5]);
    }
}
