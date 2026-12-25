// SPDX-License-Identifier: BSD-3-Clause
use super::super::{
    jobs, render,
    tests::{empty_snapshot, shown, table},
};
use super::*;
use crate::run::acts::Deed;
use std::path::Path;

/// `after` seconds before the fixture's noon, a run of this agent.
fn run(kind: Kind, id: &str, agent: &str, ago: i64, procs: &[(u32, &str)]) -> Zombie {
    let now = empty_snapshot().now.timestamp_millis();
    let member = |(pid, name): &(u32, &str)| Member::outside(*pid, 1, name, Some(300 << 20));
    Zombie {
        kind,
        run: id.into(),
        task: format!("T-{id}"),
        agent: agent.into(),
        start: (now - ago * 1000) as u64,
        why: "because".into(),
        members: procs.iter().map(member).collect(),
        dir: Some(PathBuf::from("logs").join(id)),
    }
}

fn some() -> Snapshot {
    let mut s = empty_snapshot();
    s.size = (110, 24);
    s.zombies = vec![
        run(
            Kind::Leftover,
            "a",
            "Codex-Sol",
            7200,
            &[(5, "cargo.exe"), (6, "rustc.exe")],
        ),
        run(Kind::Leftover, "b", "Codex", 600, &[(7, "bash.exe")]),
        run(Kind::Lost, "c", "Codex-Terra", 90_000, &[]),
        run(Kind::Stalled, "d", "GLM", 3000, &[(8, "python.exe")]),
    ];
    s.reconcile();
    s
}

fn press(s: &mut Snapshot, keys: &[u8]) {
    for &k in keys {
        assert!(!s.handle(k, Path::new("tests/fixtures/top")));
    }
}

/// The lines between a provider's and the next one's.
fn under(s: &Snapshot, provider: &str) -> Vec<String> {
    let text = table(s);
    let mut lines = text.lines().skip_while(|l| !l.contains(provider));
    lines.next();
    let own = lines.take_while(|l| l.starts_with("  ") || l.starts_with("> "));
    own.map(|l| l.trim().to_owned()).collect()
}

#[test]
fn nothing_shows_while_there_is_none() {
    let mut s = empty_snapshot();
    s.reconcile();
    let frame = shown(&s).join("\n");
    for word in ["lost", "orphan", "leftover", "stalled"] {
        assert!(!frame.contains(word), "{word}: {frame}");
    }
}

#[test]
fn one_line_under_the_provider_unfolds_to_rows() {
    let mut s = some();
    assert_eq!(under(&s, "Codex (OpenAI)"), ["2 leftover  1 lost"]);
    assert_eq!(under(&s, "OpenRouter"), ["1 stalled"]);
    // Down to the line; Space opens and closes it, as Right and Left do.
    while !matches!(&s.view.selected, Some(Pick::Zombies(p)) if p.starts_with("Codex")) {
        press(&mut s, b"j");
    }
    press(&mut s, b" ");
    // The memory each holds and its processes stand under RSS and PROCS, as
    // the provider's do, and the reason on the line below.
    let all = under(&s, "Codex (OpenAI)");
    let words = |row: &String| row.split_whitespace().collect::<Vec<_>>().join(" ");
    let rows = [
        "> 2 leftover 1 lost",
        "T-a Codex-Sol leftover 2h00m - 600MiB - - 2",
        "because: cargo.exe, rustc.exe",
        "T-b Codex leftover 10m00s - 300MiB - - 1",
        "because: bash.exe",
        "T-c Codex-Terra lost 25h00m because",
    ];
    assert_eq!(all.iter().map(words).collect::<Vec<_>>(), rows);
    let frame = shown(&s);
    let head = frame.iter().find(|l| l.contains("RSS")).unwrap();
    for (held, count) in [("600MiB", "2"), ("300MiB", "1")] {
        let row = frame.iter().find(|l| l.contains(held)).unwrap();
        let ends = |text: &str, of: &String| of.find(text).unwrap() + text.len();
        assert_eq!(ends(held, row), ends("RSS", head), "{frame:#?}");
        assert_eq!(row.trim_end().len(), ends("PROCS", head), "{frame:#?}");
        assert!(row.trim_end().ends_with(count), "{row}");
    }
    assert_eq!(under(&s, "OpenRouter").len(), 1, "only the chosen one");
    press(&mut s, &[0x80]);
    assert_eq!(under(&s, "Codex (OpenAI)").len(), 1);
    press(&mut s, &[0x81]);
    assert_eq!(under(&s, "Codex (OpenAI)").len(), 6);
    // The provider folded: its one line still says so.
    press(&mut s, b"k ");
    let line = under(&s, "Codex (OpenAI)");
    assert_eq!(line, ["2 leftover, 1 lost"]);
    // A plain print has no keys to unfold with.
    s.size = (0, 0);
    assert!(render(&s).0.contains("T-c  Codex-Terra  lost"));
}

#[test]
fn the_details_name_the_run_and_its_processes() {
    let mut s = some();
    s.view.unfolded.insert("Codex (OpenAI)".into());
    s.view.selected = Some(Pick::Zombie("Codex (OpenAI)".into(), "a".into()));
    press(&mut s, b"\r");
    let frame = render(&s).0;
    for part in ["T-a  Codex-Sol  leftover", "Run a", "Why because"] {
        assert!(frame.contains(part), "{part}: {frame}");
    }
    // Its processes are a table: the memory and the number of each end under
    // the name of their column, and all of them together stand first.
    let rows = |frame: &str| -> Vec<String> {
        let lines = frame.split("\r\n");
        let lines = lines.skip_while(|l| !l.starts_with("PROCESS "));
        lines
            // What the run printed stands under them.
            .take_while(|l| !l.is_empty() && !l.starts_with("Output"))
            .map(str::to_owned)
            .collect()
    };
    let line = |[process, rss, pid, run]: [&str; 4]| {
        let line = format!("{process:<14}  {rss:>9}  {pid:>7}  {run}");
        line.trim_end().to_owned()
    };
    let all = [
        line(["PROCESS", "RSS", "PID", ""]),
        line(["2 processes", "600MiB", "", ""]),
        line(["cargo.exe", "300MiB", "5", ""]),
        line(["rustc.exe", "300MiB", "6", ""]),
    ];
    assert_eq!(rows(&frame), all, "{frame}");
    assert!(
        !frame.contains("pid ") && !frame.contains("rss "),
        "{frame}"
    );
    press(&mut s, b"\r");
    s.view.selected = Some(Pick::Zombies("Codex (OpenAI)".into()));
    press(&mut s, b"\r");
    let frame = render(&s).0;
    assert!(frame.contains("Run a") && frame.contains("Run c") && !frame.contains("Run d"));
    // Of several runs, each process says which one it is of.
    let all = [
        line(["PROCESS", "RSS", "PID", "RUN"]),
        line(["3 processes", "900MiB", "", ""]),
        line(["cargo.exe", "300MiB", "5", "T-a"]),
        line(["rustc.exe", "300MiB", "6", "T-a"]),
        line(["bash.exe", "300MiB", "7", "T-b"]),
    ];
    assert_eq!(rows(&frame), all, "{frame}");
}

#[test]
fn a_run_is_stopped_only_after_a_yes() {
    let mut s = some();
    s.view.unfolded.insert("Codex (OpenAI)".into());
    let pick = |id: &str| Some(Pick::Zombie("Codex (OpenAI)".into(), id.into()));
    s.view.selected = pick("a");
    assert!(s.stoppable().is_some());
    // Every other key is a no and does nothing else.
    for no in [b'n', b'\r', b' ', 27, b'q', b'x', b'j'] {
        press(&mut s, b"x");
        let frame = shown(&s).join("\n");
        let asks = "End 2 processes of T-a (cargo.exe, rustc.exe)?";
        assert!(frame.contains(asks), "{frame}");
        press(&mut s, &[no]);
        assert!(!shown(&s).join("\n").contains(asks));
        assert_eq!(
            (&s.view.deed, &s.view.selected),
            (&None, &pick("a")),
            "{no}"
        );
    }
    press(&mut s, b"xy");
    let run = Target::Run("a".into(), Path::new("logs").join("a"));
    let deed = (Deed::Halt, run, "T-a by Codex-Sol".into());
    assert_eq!(s.view.deed, Some(deed));
    assert!(render(&s).0.contains("Halting T-a by Codex-Sol"));
    // Its row left before the answer: the yes is to nothing.
    s.view.deed = None;
    press(&mut s, b"x");
    s.zombies.remove(0);
    s.reconcile();
    press(&mut s, b"y");
    assert_eq!(s.view.deed, None);
    assert_eq!(
        s.view.selected,
        Some(Pick::Zombies("Codex (OpenAI)".into()))
    );
}

#[test]
fn a_run_just_stopped_says_so_until_the_next_scan() {
    let mut s = some();
    s.view.unfolded.insert("Codex (OpenAI)".into());
    s.view.selected = Some(Pick::Zombie("Codex (OpenAI)".into(), "a".into()));
    press(&mut s, b"xy");
    assert_eq!(s.errands().len(), 1);
    let line = |s: &Snapshot| {
        let mut rows = under(s, "Codex (OpenAI)").into_iter();
        rows.find(|l| l.contains("T-a")).unwrap()
    };
    // Under way, whatever key comes next.
    press(&mut s, b"s");
    let halting = "Halting T-a by Codex-Sol";
    assert!(render(&s).0.contains(halting));
    assert!(line(&s).contains("  leftover  "));
    let run = Target::Run("a".into(), Path::new("logs").join("a"));
    let done = |answer| super::super::errand::Done::Acted(Deed::Halt, run.clone(), answer);
    s.done(
        done(Err("T-a not halted: denied".into())),
        std::time::Instant::now(),
    );
    assert!(line(&s).contains("  leftover  "));
    assert!(render(&s).0.contains("T-a not halted: denied"));
    s.done(done(Ok("T-a: halted".into())), std::time::Instant::now());
    assert!(line(&s).contains("  stopped  "), "{}", line(&s));
    assert!(!render(&s).0.contains(halting));
}

#[test]
fn what_has_nothing_to_stop_offers_no_key() {
    let mut s = some();
    s.zombies.push(Zombie {
        dir: None,
        ..run(Kind::Orphan, "pid 9", "Claude", 60, &[(9, "claude")])
    });
    s.view.unfolded.insert("Codex (OpenAI)".into());
    s.view.unfolded.insert("Claude (Anthropic)".into());
    for pick in [
        Pick::Zombie("Codex (OpenAI)".into(), "c".into()),
        Pick::Zombie("Claude (Anthropic)".into(), "pid 9".into()),
        Pick::Zombies("Codex (OpenAI)".into()),
        Pick::Provider("Codex (OpenAI)".into()),
    ] {
        s.view.selected = Some(pick.clone());
        assert_eq!(s.stoppable(), None, "{pick:?}");
        press(&mut s, b"xy");
        assert_eq!(s.view.deed, None, "{pick:?}");
        s.view.detail = None;
    }
}

#[test]
fn an_agent_of_no_known_provider_stands_under_other() {
    let mut s = empty_snapshot();
    s.zombies = vec![run(Kind::Lost, "a", "mystery", 60, &[])];
    s.reconcile();
    assert_eq!(under(&s, jobs::OTHER), ["1 lost"]);
}

/// pid, parent, start, image, arguments.
type Row<'a> = (u32, u32, u64, &'a str, &'a [&'a str]);

fn sample(rows: &[Row]) -> crate::Snapshot {
    let mut s = crate::Snapshot::default();
    for (pid, parent, start, image, args) in rows {
        let command = crate::Command {
            image: (*image).into(),
            argv: args.iter().map(|a| a.to_string()).collect(),
            ..Default::default()
        };
        let process = crate::ProcessSample {
            parent: Some(*parent),
            start: *start,
            entry: crate::recognize(image, args),
            command: crate::candidate(image).then_some(command),
            resident_bytes: Some(5),
            ..Default::default()
        };
        s.processes.insert(*pid, process);
    }
    s
}

#[test]
fn an_agent_whose_session_left_is_an_orphan() {
    let exec: &[&str] = &["exec", "T1 go"];
    let session = (2, 1, 2, "claude.exe", &[][..]);
    let shell = (3, 2, 3, "bash.exe", &[][..]);
    let agent = (4, 3, 4, "codex.exe", exec);
    let mut seen = Sessions::default();
    assert!(seen.look(&sample(&[session, shell, agent]), 7).is_empty());
    // The shell between them may go; the session is what counts.
    assert!(seen.look(&sample(&[session, agent]), 8).is_empty());
    let gone = seen.look(&sample(&[agent]), 9);
    assert_eq!(gone.len(), 1);
    assert_eq!(
        (gone[0].kind, gone[0].agent.as_str()),
        (Kind::Orphan, "Codex")
    );
    assert_eq!(gone[0].why, "the session that started it (pid 2) is gone");
    assert_eq!((gone[0].bytes(), &gone[0].dir), (Some(5), &None));
    // The session's number, taken by another.
    let taken = sample(&[(2, 1, 9, "claude.exe", &[]), agent]);
    assert_eq!(seen.look(&taken, 10).len(), 1);
    // The agent ended, and its number went to another.
    let other = sample(&[(4, 1, 11, "codex.exe", exec)]);
    assert!(seen.look(&other, 11).is_empty());
}

#[test]
fn only_a_session_seen_above_a_headless_agent_makes_an_orphan() {
    let exec: &[&str] = &["exec", "T1 go"];
    let run: &[&str] = &["run", "--agent", "Codex", "--", "codex"];
    let session = (2, 1, 2, "claude.exe", &[][..]);
    let cases: [(&str, Vec<Row>); 4] = [
        ("never seen above it", vec![(4, 2, 4, "codex.exe", exec)]),
        ("at a prompt", vec![session, (4, 2, 4, "codex.exe", &[])]),
        (
            "an aeon run between",
            vec![
                session,
                (3, 2, 3, "aeon.exe", run),
                (4, 3, 4, "codex.exe", exec),
            ],
        ),
        (
            "a parent's reused number",
            vec![(2, 1, 9, "claude.exe", &[]), (4, 2, 4, "codex.exe", exec)],
        ),
    ];
    for (what, rows) in cases {
        let mut seen = Sessions::default();
        seen.look(&sample(&rows), 1);
        let later: Vec<_> = rows.into_iter().filter(|r| r.0 == 4).collect();
        assert!(seen.look(&sample(&later), 2).is_empty(), "{what}");
    }
}

#[test]
fn a_scan_is_asked_for_every_ten_seconds_and_at_once_after_an_act() {
    let state = crate::scratch::test_dir("scans");
    let mut scans = Scans::new(Some(state.clone()));
    let wait = Duration::from_secs(20);
    let t0 = Instant::now();
    assert_eq!(scans.poll(t0, wait), (Vec::new(), Vec::new()));
    assert_eq!(scans.asked, Some(t0));
    let t1 = t0 + EVERY / 2;
    scans.poll(t1, wait);
    assert_eq!(scans.asked, Some(t0));
    scans.renew();
    scans.poll(t1, wait);
    assert_eq!(scans.asked, Some(t1));
    std::fs::remove_dir_all(state).unwrap();
}
