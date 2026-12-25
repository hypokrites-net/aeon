// SPDX-License-Identifier: BSD-3-Clause
use super::super::{
    errand::{Done, Errand},
    keys, render,
    tests::agents_fixture,
    writers,
};
use super::*;

const LOGS: &str = "tests/fixtures/top";
const LEFT: &[u8] = b"\x1b[D";
const RIGHT: &[u8] = b"\x1b[C";
const DOWN: &[u8] = b"\x1b[B";
const CODEX: &str = "Codex (OpenAI)";

pub(in crate::live) fn send(s: &mut Snapshot, bytes: &[u8]) {
    assert!(!ends(s, bytes), "{bytes:?} ended the view");
}

pub(in crate::live) fn ends(s: &mut Snapshot, bytes: &[u8]) -> bool {
    let mut decoder = keys::Decoder::default();
    let mut end = false;
    // At last nothing comes for a while: an Esc is only that.
    for byte in bytes.iter().copied().map(Some).chain([None]) {
        let key = decoder.feed(byte);
        end |= match (key, &decoder) {
            (Some(_), &keys::Decoder::Click(x, y)) => s.click(x, y, Path::new(LOGS)),
            (Some(key), &keys::Decoder::Wheel(x, y)) => s.wheel(key, (x, y), Path::new(LOGS)),
            (Some(key), _) => s.handle(key, Path::new(LOGS)),
            (None, &keys::Decoder::Drag(x, y)) => {
                s.drag((x, y), Path::new(LOGS));
                false
            }
            (None, keys::Decoder::Release) => {
                s.release();
                false
            }
            (None, &keys::Decoder::Letter(c)) => {
                decoder = keys::Decoder::default();
                s.letter(c, Path::new(LOGS));
                false
            }
            (None, _) => false,
        };
    }
    end
}

fn strikes(now: Time) -> Arc<crate::strike::Strikes> {
    let mut all = crate::strike::Strikes::default();
    let run = |agent: &str, task: &str, minutes: i64, more: Value| {
        let end = now - chrono::Duration::minutes(minutes);
        let mut run = serde_json::json!({
            "agent": agent, "task": task, "title": format!("title of {task}"),
            "finished": true, "end": end.to_rfc3339(), "ts": end.to_rfc3339(),
            "duration_s": 72.0,
        });
        run.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        run
    };
    let ok =
        serde_json::json!({"cause": "ok", "landed": true, "stdout_tail": "All of it is done."});
    let bad = serde_json::json!({"cause": "rate_limit", "cause_line": "429 too many"});
    all.feedback.runs = [
        ("run-1".to_owned(), run("Codex", "T1", 3, ok)),
        ("run-2".to_owned(), run("Claude", "T2", 9, bad)),
    ]
    .into();
    all.feedback.settle();
    Arc::new(all)
}

fn ledger() -> Arc<writers::Ledger> {
    let root = crate::scratch::test_dir("board");
    let line = |agent: &str, task: &str, at: &str, host: &str| {
        serde_json::json!({"type": "x", "event": "outcome", "lmagent": agent, "lmtask": task,
            "time": at, "lmhost": host, "result": "landed"})
        .to_string()
            + "\n"
    };
    let all = line("Reef", "L1", "2026-12-17T11:59:30Z", "desk#1")
        + &line("Kelp", "L2", "2026-12-17T10:00:00Z", "desk#1")
        + &line("Reef", "L3", "2026-12-16T10:00:00Z", "");
    std::fs::write(
        root.join("events.jsonl"),
        all.replace(",\"lmhost\":\"\"", ""),
    )
    .unwrap();
    let mut reader = writers::Reader::default();
    while reader.poll(&root).records() < 3 {
        std::thread::sleep(Duration::from_millis(2));
    }
    reader.poll(&root)
}

/// The same with keys that signed there.
pub(in crate::live) fn signed(name: &str) -> (Arc<writers::Ledger>, String) {
    let (root, print) = crate::identity::tests::who::sample(name);
    let mut reader = writers::Reader::default();
    while reader.poll(&root).files == 0 {
        std::thread::sleep(Duration::from_millis(2));
    }
    (reader.poll(&root), print)
}

pub(in crate::live) fn some() -> Snapshot {
    let mut s = agents_fixture();
    s.size = (120, 40);
    s.strikes = strikes(s.now);
    s.ledger = ledger();
    s.chained = "no chain yet".into();
    s.view.board = Some(Board::new(Depth::None));
    s.reconcile();
    s
}

/// The screen without colours.
pub(in crate::live) fn rows(s: &Snapshot) -> Vec<String> {
    let plain = |row: &str| {
        let mut parts = row.split('\x1b');
        let first = parts.next().unwrap().to_owned();
        parts.fold(first, |out, part| out + part.split_once('m').unwrap().1)
    };
    render(s).0.split("\r\n").map(plain).collect()
}

pub(in crate::live) fn has(s: &Snapshot, text: &str) -> bool {
    rows(s).iter().any(|r| r.contains(text))
}

fn marked(s: &Snapshot) -> String {
    let all = rows(s);
    let all: Vec<_> = all.iter().filter(|r| r.contains('▸')).collect();
    assert_eq!(all.len(), 1, "one mark");
    all[0].split('▸').nth(1).unwrap().to_owned()
}

fn panel(s: &Snapshot) -> Panel {
    s.board().unwrap().panel
}

/// Click where `text` stands.
pub(in crate::live) fn click(s: &mut Snapshot, text: &str) {
    let all = rows(s);
    let y = all
        .iter()
        .position(|r| r.contains(text))
        .unwrap_or_else(|| panic!("no {text}"));
    let x = all[y].split(text).next().unwrap().chars().count();
    let bytes = format!("\x1b[<0;{};{}M", x + 1, y + 1);
    send(s, bytes.as_bytes());
}

#[test]
fn a_small_screen_and_a_view_without_a_board_keep_the_plain_table() {
    let mut s = some();
    assert!(has(&s, "agents and tasks"));
    s.size = (79, 30);
    assert!(!has(&s, "agents and tasks"));
    s.size = (120, 40);
    s.view.board = None;
    assert!(!has(&s, "agents and tasks"));
}

#[test]
fn on_a_small_screen_d_opens_the_ledgers_page_until_the_panels_have_room() {
    let mut s = some();
    s.resize((70, 20));
    send(&mut s, b"d");
    assert!(has(&s, "HOST, AGENT"), "{:#?}", rows(&s));
    // The keys are the panels' again as soon as they show.
    s.resize((120, 40));
    assert!(!has(&s, "HOST, AGENT"));
    send(&mut s, b"e");
    assert!(s.view.page.is_none() && panel(&s) == Panel::Events);
}

#[test]
fn the_frame_of_a_form_cuts_no_word_of_it() {
    let mut s = some();
    let end = serde_json::json!({"event":"end","agent":"Codex","run_id":"run-1","result":"landed","ts":"2026-12-17T11:59:00Z"});
    s.strikes = Arc::new(crate::strike::Strikes::from_events(&[end]));
    s.size = (80, 24);
    s.view.selected = Some(Pick::Provider(CODEX.into()));
    send(&mut s, b"f");
    let shown = rows(&s).join(" ");
    for word in "aeon strike run-1 --include-landed --reason TEXT".split(' ') {
        assert!(shown.contains(&format!(" {word} ")), "{word} in {shown}");
    }
}

#[test]
fn a_terminal_without_the_signs_gets_no_board() {
    let var = |term: &'static str| move |name: &str| (name == "TERM").then(|| term.to_owned());
    assert!(depth(var("xterm-256color"), true).is_some());
    assert!(depth(var("linux"), true).is_none());
    assert!(depth(var("dumb"), true).is_none());
}

#[test]
fn letters_and_tab_go_from_panel_to_panel() {
    let mut s = some();
    for (key, to) in [
        (b"e", Panel::Events),
        (b"o", Panel::Providers),
        (b"d", Panel::Ledger),
        (b"a", Panel::Agents),
        (b"\t", Panel::Events),
        (b"\t", Panel::Ledger),
        (b"\t", Panel::Agents),
    ] {
        send(&mut s, key);
        assert_eq!(panel(&s), to);
        marked(&s);
    }
    // A hidden panel is passed over, and comes back when it is selected.
    send(&mut s, b"5\t\t");
    assert_eq!(panel(&s), Panel::Agents);
    assert!(!has(&s, "Host, agent"));
    send(&mut s, b"d");
    assert!(has(&s, "Host, agent"));
    // Hiding the one the keys are in goes back to the agents.
    send(&mut s, b"5");
    assert_eq!(panel(&s), Panel::Agents);
}

#[test]
fn each_panel_keeps_the_row_one_was_on() {
    let mut s = some();
    send(&mut s, DOWN);
    let own = s.view.selected.clone();
    send(&mut s, b"e");
    send(&mut s, DOWN);
    let event = s.view.selected.clone();
    send(&mut s, b"a");
    assert_eq!(s.view.selected, own);
    send(&mut s, b"e");
    assert_eq!(s.view.selected, event);
}

#[test]
fn an_event_opens_in_the_inspector_over_the_providers() {
    let mut s = some();
    send(&mut s, b"e");
    assert!(marked(&s).contains("finished"), "{}", marked(&s));
    assert!(has(&s, "Enter Details"));
    send(&mut s, b"\r");
    for text in [
        "title of T1",
        "All of it is done.",
        "Esc Back",
        "1 of 2",
        "failed",
    ] {
        assert!(has(&s, text), "{text}\n{}", rows(&s).join("\n"));
    }
    send(&mut s, DOWN);
    assert!(has(&s, "429 too many") && has(&s, "rate_limit") && has(&s, "2 of 2"));
    send(&mut s, b"\x1b");
    assert!(s.view.detail.is_none());
    click(&mut s, "T1 ");
    assert!(has(&s, "All of it is done."));
}

#[test]
fn an_event_is_never_acted_on_as_a_process() {
    let mut s = some();
    s.view.actions = true;
    let jobs = s.jobs_now();
    let mut now = agents_fixture();
    now.size = s.size;
    now.view.board = s.view.board.take();
    // 301 is gone, then its number is used again.
    let job = jobs.into_iter().find(|(j, _)| j.id == "301").unwrap();
    let board = now.view.board.as_mut().unwrap();
    let (job, log) = job;
    board.gone.push_front(Gone {
        job,
        at: now.now,
        log,
    });
    send(&mut now, b"e");
    assert_eq!(
        now.view.selected,
        Some(Pick::Job(CODEX.into(), "301".into()))
    );
    for act in [Act::Freeze, Act::Halt, Act::Priority, Act::Slow] {
        assert_eq!(now.usable(act), Err("This has ended".into()));
    }
    send(&mut now, b"d");
    assert!(now.usable(Act::Halt).is_err());
}

#[test]
fn what_leaves_without_a_record_is_an_event_until_it_is_back() {
    let mut s = some();
    let job = s
        .jobs_now()
        .into_iter()
        .find(|(j, _)| j.id == "301")
        .unwrap();
    s.part(vec![job.clone()]);
    assert!(s.board().unwrap().gone.is_empty(), "it still runs");
    let mut gone = job;
    gone.0.id = "77".into();
    gone.0.task = None;
    gone.0.elapsed = Some(20);
    s.part(vec![gone.clone()]);
    assert!(!has(&s, "○ ended"), "a question to a CLI is no event");
    gone.0.elapsed = Some(200);
    s.part(vec![gone]);
    assert!(has(&s, "○ ended"));
}

#[test]
fn left_and_right_sort_the_selected_panel_and_r_reverses_it() {
    let mut s = some();
    assert!(has(&s, "< task >"));
    s.view.sort = Sort::Cpu;
    // On the agents they fold, as in the plain view: `s` sorts there.
    assert!(has(&s, "< cpu >"));
    let provider = s.view.selected.as_ref().unwrap().provider().to_owned();
    send(&mut s, LEFT);
    assert!(has(&s, "< cpu >") && s.view.folded.contains(&provider));
    send(&mut s, RIGHT);
    assert!(s.view.folded.is_empty());
    send(&mut s, b"s");
    assert!(has(&s, "< memory >") && s.view.sort == Sort::Memory);
    send(&mut s, b"r");
    assert!(has(&s, "< memory reversed >") && s.view.reversed);
    click(&mut s, "< memory");
    assert!(has(&s, "< cpu reversed >"));
    send(&mut s, b"r");
    send(&mut s, b"e");
    let first = marked(&s);
    send(&mut s, b"r");
    assert!(has(&s, "< time reversed >"));
    let after: Vec<_> = rows(&s)
        .into_iter()
        .filter(|r| r.contains("ago "))
        .collect();
    assert!(first.contains("T1") && after[0].contains("T2"), "{after:?}");
    send(&mut s, RIGHT);
    assert!(has(&s, "< outcome reversed >"));
    click(&mut s, "< outcome");
    assert!(has(&s, "< time reversed >"));
}

#[test]
fn plus_equals_and_minus_change_the_delay_in_the_menu() {
    let mut s = some();
    let now = s.view.delay.to_string();
    assert!(has(&s, &format!("+/- {now} · Enter Details · F10 Quit")));
    send(&mut s, b"+=");
    let more = s.view.delay.longer().shorter().to_string();
    assert!(more != now && has(&s, &format!("+/- {more}")));
    send(&mut s, b"--");
    assert!(has(&s, &format!("+/- {now}")));
    click(&mut s, "+/-");
    assert!(!has(&s, &format!("+/- {now}")));
    let all = rows(&s);
    let x = all[39].split("F10").next().unwrap().chars().count() + 1;
    assert!(
        ends(&mut s, format!("\x1b[<0;{x};40M").as_bytes()),
        "quit is a click"
    );
}

#[test]
fn the_ledger_has_its_hosts_with_who_writes_from_them() {
    let mut s = some();
    send(&mut s, b"d");
    assert!(marked(&s).contains("desk"));
    for text in ["1/2 writing", "├ Reef", "└ Kelp", "● writing"] {
        assert!(has(&s, text), "{text}\n{}", rows(&s).join("\n"));
    }
    assert!(!has(&s, "unknown host"));
    // What a writer works on stands in its details, not beside its name.
    let reef = rows(&s).into_iter().find(|r| r.contains("├ Reef")).unwrap();
    assert!(!reef.contains("L1") && !reef.contains("L3"), "{reef}");
    send(&mut s, b"\r");
    for text in [
        "Records",
        "0.1 over the last 10 minutes",
        "Reef outcome L1: landed",
        "Reef outcome L3: landed",
        "none: from before the chain",
        "1 of them, from before records named a host",
    ] {
        assert!(has(&s, text), "{text}\n{}", rows(&s).join("\n"));
    }
    send(&mut s, DOWN);
    assert!(has(&s, "Tasks now"));
    send(&mut s, b"\x1b");
    send(&mut s, b" ");
    assert!(marked(&s).contains("desk") && !has(&s, "├ Reef") && has(&s, "+ desk"));
    send(&mut s, b" ");
    assert!(has(&s, "├ Reef"));
}

#[test]
fn a_provider_with_money_shows_what_is_left_of_the_last_payment() {
    let mut s = some();
    let mut usage = crate::agents::usage::Usage::default();
    (usage.balance_usd, usage.left_share) = (Some(42.), Some(0.84));
    s.readings.insert("OpenRouter".into(), usage);
    let all = rows(&s);
    let line = all.iter().find(|r| r.contains("$42.00")).unwrap();
    assert!(line.contains("84% left"), "{line}");
}

#[test]
fn the_inspector_says_what_the_user_calls_the_account() {
    let home = crate::scratch::test_dir("board-account");
    let text = "[providers]\naccount-codex = work";
    let _trial = crate::settings::tests::trial(&home, text);
    let mut s = some();
    let of = |s: &Snapshot| {
        let facts = s.inspected_provider(&Now::of(s), CODEX).facts;
        facts.into_iter().find(|f| f.0 == "Account").unwrap().1
    };
    assert!(of(&s).starts_with("work, "), "{}", of(&s));
    // And what is wrong in the settings stands in the last lines.
    s.view.warning = Some("line 3 of the settings".into());
    assert!(has(&s, "WARNING line 3 of the settings"));
}

#[test]
fn a_target_moves_the_mark_and_the_inspector_says_who_set_it() {
    let mut s = some();
    let reset = s.now + chrono::Duration::days(4);
    let lines = |more: String| {
        let (seen, reset) = (s.now - chrono::Duration::minutes(5), reset.to_rfc3339());
        let read = format!(
            r#"{{"event":"probe","agent":"Codex","window":"weekly","used_pct":60,"resets_at":"{reset}","ts":"{}"}}"#,
            seen.to_rfc3339()
        );
        let ledger = crate::ledger::read((read + "\n" + &more).as_bytes()).unwrap();
        crate::agents::usage::rows(&ledger, s.now)
    };
    let ends = s.now + chrono::Duration::days(1);
    let target = format!(
        r#"{{"event":"target","agent":"Codex","ends":"{}","use":88,"why":"pressed then","by":"planner","lmsig":"x y","ts":"{}"}}"#,
        ends.to_rfc3339(),
        s.now.to_rfc3339()
    );
    let now = s.now;
    let less = lines(target.replace("88", "70"));
    let (plain, moved) = (lines(String::new()), lines(target));
    let mut told = |readings: &BTreeMap<_, _>| {
        s.readings = readings.clone();
        let even = s.balance("Codex (OpenAI)").even.unwrap();
        let facts = s.inspected_provider(&Now::of(&s), CODEX).facts;
        let of = |name: &str| facts.iter().find(|f| f.0 == name).map(|f| f.1.clone());
        (
            (even * 100.).round(),
            of("Target"),
            of("At this use").unwrap(),
        )
    };
    // 60% in three days: 40% more take two, 28% more longer than one.
    let (even, target, use_) = told(&plain);
    assert_eq!(
        (even, target, use_.as_str()),
        (57., None, "ends 2d before the reset")
    );
    assert_eq!(told(&less).2, "ends 12h before the target");
    let (even, target, use_) = told(&moved);
    let until = crate::zone::short(ends, now, &crate::zone::here);
    let said = format!("88% until {until}, set by planner: pressed then");
    assert_eq!((even, target), (34., Some(said.clone())));
    assert_eq!(use_, "lasts until the target");
    // The classic view has it in the details.
    s.view.board = None;
    s.view.selected = Some(Pick::Provider("Codex (OpenAI)".into()));
    s.view.detail = Some(Vec::new());
    s.refresh_detail();
    let detail = s.view.detail.clone().unwrap();
    assert!(detail.contains(&format!("Target {said}")), "{detail:?}");
}

#[test]
fn signatures_are_counted_among_the_records_that_could_have_one() {
    let mut s = some();
    send(&mut s, b"d");
    send(&mut s, b"\r");
    let mut told = |signed: u64, chained: u64| {
        let mut ledger = (*s.ledger).clone();
        let usage = &mut ledger.hosts.get_mut("desk").unwrap().usage;
        (usage.records, usage.signed, usage.chained) = (19_909, signed, chained);
        s.ledger = Arc::new(ledger);
        rows(&s).join("\n")
    };
    assert!(told(4, 73).contains("4 of the chain's 73 records"));
    assert!(told(0, 73).contains("0 of the chain's 73 records"));
}

/// Old lines that a record has sealed are no warning: they are told with the
/// ledger, on its page and in the details of a host.
#[test]
fn sealed_lines_stand_with_the_ledger_and_not_on_the_first_screen() {
    let root = crate::scratch::test_dir("board-sealed");
    let event = serde_json::json!({"event": "note"});
    let record = || {
        let log = crate::chain::Log::Records;
        crate::chain::append_value(&root, log, &event).unwrap();
    };
    record();
    let old = crate::store::ledger_dir(&root).join("old.jsonl");
    std::fs::write(&old, "{\"event\":\"note\"}\n".repeat(3)).unwrap();
    record();
    let status = crate::chain::status(&root);
    let mut s = some();
    s.chain = status.warning();
    (s.chained, s.sealed) = writers::state(&status);
    assert_eq!(
        (&s.chain, s.chained.as_str()),
        (&None, "chain whole, 4 records")
    );
    let calm = "3 older lines in 1 file were written without the chain";
    for classic in [false, true] {
        s.size = (200, 50);
        if classic {
            s.view.board = None;
        }
        let first = rows(&s).join("\n");
        assert!(!first.contains("older lines") && !first.contains("WARNING"));
        send(&mut s, b"d");
        if !classic {
            assert!(!has(&s, "older lines"));
            send(&mut s, b"\r");
        }
        let words = rows(&s).join(" ").replace('│', " ");
        let words: Vec<_> = words.split_whitespace().collect();
        assert!(words.join(" ").contains(calm), "{classic} {words:?}");
        send(&mut s, b"\x1b");
    }
}

#[test]
fn the_ledger_names_who_signed() {
    let mut s = some();
    let (ledger, print) = signed("board-signed");
    s.ledger = ledger;
    let short: String = print.chars().take(15).collect();
    for size in [(120, 40), (200, 50)] {
        s.size = size;
        send(&mut s, b"d");
        let key = has(&s, "desk  2/3 writing  key machine ");
        assert_eq!(key, size.0 == 200, "only where the whole of it has room");
        let host = marked(&s);
        assert_eq!(host.contains("key "), size.0 == 200, "{host}");
        assert!(!host.contains('…'), "a part of a name is none: {host}");
        send(&mut s, b"\r");
        let host = rows(&s).join("\n");
        for text in [
            "Signed    6 of the chain's 9 records",
            "Refused   1 signature",
            &format!("Key       machine · desk · {short}…"),
            "5 records, the last ",
            &format!("  {print} "),
            "Key       Ana · administrator · SHA256:",
        ] {
            assert!(host.contains(text), "{text}\n{host}");
        }
        for _ in 0..2 {
            send(&mut s, b"JJJJJJJJJJJJJJJJJJJJ");
        }
        for text in [
            "signature refused: the signature does not fit",
            "signed by SHA256:doxiASlJ…, no name known",
        ] {
            assert!(has(&s, text), "{text}\n{}", rows(&s).join("\n"));
        }
        let all = rows(&s);
        for (record, by) in [
            ("#5 Reef end L1 ", " signed by machine · desk "),
            ("#4 no agent identity ", " signed by Ana "),
        ] {
            let line = all.iter().find(|r| r.contains(record)).unwrap();
            assert!(line.contains(by), "{line}");
        }
        let unsigned = all
            .iter()
            .position(|r| r.contains("#9 Kelp end L4"))
            .unwrap();
        assert!(!all[unsigned].contains("signed"));
        assert!(!all[unsigned + 1].contains("signed by SHA"));
        send(&mut s, DOWN);
        send(&mut s, DOWN);
        let reef = rows(&s).join("\n");
        assert!(reef.contains("1 record, the last 30s ago"), "{reef}");
        assert!(!reef.contains("Ana ·"), "she signed nothing for Reef");
        send(&mut s, b"kk");
        send(&mut s, b"\x1b");
    }
}

#[test]
fn the_last_words_are_read_only_while_the_inspector_is_open() {
    let mut s = some();
    let log = PathBuf::from("a.jsonl");
    let job = s.jobs_now().into_iter().next().unwrap().0;
    let board = s.view.board.as_mut().unwrap();
    let gone = Gone {
        job: Run {
            id: "77".into(),
            task: None,
            ..job
        },
        at: s.now,
        log: Some(log.clone()),
    };
    board.gone.push_front(gone);
    send(&mut s, b"e");
    let asked = |s: &Snapshot| {
        s.view
            .wants
            .iter()
            .filter(|e| matches!(e, Errand::Words(_)))
            .count()
    };
    assert_eq!(asked(&s), 0);
    send(&mut s, b"\r");
    assert_eq!(asked(&s), 1);
    let words = Words {
        last: "The very last words.".into(),
        steps: vec![(None, "Read notes.md".into())],
    };
    s.done(
        Done::Words(log.clone(), Some(words.clone())),
        std::time::Instant::now(),
    );
    assert!(has(&s, "The very last words.") && has(&s, "Read notes.md"));
    send(&mut s, b"\x1b");
    assert!(s.board().unwrap().words.is_none());
    // What comes too late is not kept.
    s.done(Done::Words(log, Some(words)), std::time::Instant::now());
    assert!(s.board().unwrap().words.is_none());
}

#[test]
fn the_help_says_how_the_inspector_opens() {
    let mut s = some();
    s.size.1 = 80;
    send(&mut s, b"\x1bOP");
    let help = keys::board_help(s.size).join(" ");
    for text in [
        "Tab",
        "details of the selected row",
        "back from a second line, the details",
        "reverse that order",
    ] {
        assert!(help.contains(text), "{text}");
    }
    assert!(has(&s, "Panes (--look)") && has(&s, "select a pane"));
    send(&mut s, b"\x1bOP");
    assert!(!has(&s, "select a pane"));
}

#[test]
fn a_menu_stands_above_the_last_line_and_a_click_does_its_item() {
    let mut s = some();
    send(&mut s, b"\x1bOS");
    let all = rows(&s);
    assert!(
        all[38].contains("sort by cpu") || all[38].to_lowercase().contains("sort"),
        "{}",
        all[38]
    );
    send(&mut s, b"\x1b");
    assert!(s.view.menu.is_none());
}

#[test]
fn the_computers_halves_are_the_agents_and_all_else() {
    let mut m = Meter::default();
    m.share(
        ["Memory", "Memory", "Mem"],
        Some(0.5),
        Some(0.2),
        &ROOM,
        None,
    );
    assert_eq!(
        (m.halves[0].figure.as_str(), m.halves[1].figure.as_str()),
        ("20%", "30%")
    );
    // Their own figure is never more than the whole.
    m.share(
        ["Memory", "Memory", "Mem"],
        Some(0.1),
        Some(0.2),
        &ROOM,
        None,
    );
    assert_eq!(
        (m.halves[0].figure.as_str(), m.halves[1].figure.as_str()),
        ("10%", "0%")
    );
    m.share(["Memory", "Memory", "Mem"], None, None, &ROOM, None);
    assert_eq!((m.figure.as_str(), m.halves[0].figure.as_str()), ("-", ""));
    let mut n = Meter::default();
    n.traffic([Some(2e6), Some(5e5)], Some(1.25e8));
    assert_eq!(n.figure, "2.5 MB/s");
    assert_eq!((n.share, n.full), (Some(0.02), 2e6));
}

/// Frames for pictures: `AEON_FRAMES=DIR cargo test -- --ignored frames`.
#[test]
#[ignore = "writes the frames to a folder"]
fn frames() {
    let dir = PathBuf::from(std::env::var_os("AEON_FRAMES").unwrap());
    for size in [(80, 24), (120, 40), (200, 60)] {
        let mut s = some();
        s.size = size;
        s.view.board = Some(Board::new(Depth::True));
        s.view.board.as_mut().unwrap().shown[4] = panels::roomy(size);
        let board = s.view.board.as_mut().unwrap();
        let cores = Some("24 cores".to_owned());
        for i in 0..600 {
            let wave = |speed: f64, from: f64| from + 0.2 * (f64::from(i) * speed).sin();
            let (cpu, memory, disk) = (wave(0.07, 0.5), wave(0.01, 0.6), wave(0.11, 0.3));
            let own = Some(0.6 * cpu);
            board.meters[0].share(
                ["Processor", "CPU", "CPU"],
                Some(cpu),
                own,
                &USE,
                cores.clone(),
            );
            let own = Some(0.3 * memory);
            board.meters[1].share(["Memory", "Memory", "Mem"], Some(memory), own, &ROOM, None);
            board.meters[2].share(
                ["Disks", "Disks", "Disk"],
                Some(disk),
                Some(0.8 * disk),
                &USE,
                None,
            );
            let bytes = |n: f64| Some(4e6 * n);
            let both = [bytes(wave(0.09, 0.45)), bytes(wave(0.05, 0.25))];
            board.meters[3].traffic(both, Some(1.25e8));
        }
        s.reconcile();
        let save = |s: &Snapshot, name: &str| {
            let to = dir.join(format!("{name}-{}x{}.ansi", size.0, size.1));
            std::fs::write(to, render(s).0).unwrap();
        };
        save(&s, "board");
        for (i, theme) in panels::THEMES.iter().enumerate().filter(|_| size.0 == 120) {
            s.view.board.as_mut().unwrap().theme = i;
            save(&s, &format!("theme-{}", theme.name.replace(' ', "-")));
        }
        s.view.board.as_mut().unwrap().theme = 0;
        send(&mut s, b"mmmmm");
        save(&s, "picker");
        send(&mut s, b"\x1b");
        send(&mut s, b"e\r");
        save(&s, "event");
        send(&mut s, b"\x1b");
        send(&mut s, b"d\r");
        save(&s, "ledger");
    }
}

#[test]
fn the_colours_are_chosen_from_a_list_that_shows_each_at_once() {
    let mut s = some();
    let theme = |s: &Snapshot| s.board().unwrap().theme;
    let on = |s: &Snapshot, name: &str| has(s, &format!("▸ {name} "));
    send(&mut s, b"m");
    assert!(on(&s, "btop") && has(&s, "Enter keeps, Esc undoes"));
    send(&mut s, DOWN);
    assert!(on(&s, "dark") && has(&s, "theme dark"));
    send(&mut s, b"\x1b");
    assert!(theme(&s) == 0 && has(&s, "theme btop"));
    send(&mut s, b"m\x1b[F\r");
    assert_eq!(theme(&s), panels::THEMES.len() - 1);
    assert_eq!(s.view.choices().theme, Some(panels::THEMES.len() - 1));
    // Another key keeps the colours and does its own.
    send(&mut s, b"mme");
    assert_eq!((theme(&s), panel(&s)), (0, Panel::Events));
}

#[test]
fn a_terminal_without_panels_says_why() {
    assert_eq!(panels::LEAST, (80, 22), "the words name them");
    assert_eq!(missing(true, (80, 22)), None);
    for size in [(79, 22), (80, 21)] {
        assert!(
            missing(true, size)
                .unwrap()
                .contains("80 columns and 22 rows")
        );
    }
    assert!(missing(false, (200, 60)).unwrap().contains("classic view"));
}

fn mouse(s: &mut Snapshot, button: u8, (x, y): (usize, usize), end: char) {
    send(
        s,
        format!("\x1b[<{button};{};{}{end}", x + 1, y + 1).as_bytes(),
    );
}

/// The column and the row where `text` stands.
fn at(s: &Snapshot, text: &str) -> (usize, usize) {
    let all = rows(s);
    let y = all.iter().position(|r| r.contains(text)).unwrap();
    let before = all[y].split(text).next().unwrap();
    (before.chars().count(), y)
}

#[test]
fn borders_are_dragged_remembered_when_let_go_and_reset() {
    let mut s = some();
    let first = rows(&s);
    // The border between the columns, by its left line.
    mouse(&mut s, 0, (59, 20), 'M');
    assert_eq!(rows(&s), first, "a click alone moves nothing");
    mouse(&mut s, 32, (69, 20), 'M');
    let bar = |s: &Snapshot, x: usize| rows(s)[20].chars().nth(x).unwrap();
    assert_eq!((bar(&s, 69), bar(&s, 70)), ('│', '│'), "{}", rows(&s)[20]);
    assert!(s.view.choices().sizes.unwrap().is_empty(), "not yet let go");
    mouse(&mut s, 0, (69, 20), 'm');
    let kept = s.view.choices().sizes.unwrap();
    assert_eq!(kept.len(), 1);
    // Let go is let go, and neither side gets too small.
    let moved = rows(&s);
    mouse(&mut s, 32, (10, 20), 'M');
    assert_eq!(rows(&s), moved);
    mouse(&mut s, 0, (69, 20), 'M');
    mouse(&mut s, 32, (1, 20), 'M');
    assert_eq!((bar(&s, 49), bar(&s, 50)), ('│', '│'));
    mouse(&mut s, 0, (1, 20), 'm');
    // The line over the agents, by a part without a name on it.
    let y = at(&s, "agents and tasks").1;
    mouse(&mut s, 0, (30, y), 'M');
    mouse(&mut s, 32, (30, y + 4), 'M');
    mouse(&mut s, 0, (30, y + 4), 'm');
    assert_eq!(at(&s, "agents and tasks").1, y + 4);
    send(&mut s, b"0");
    assert_eq!(rows(&s), first);
    assert!(s.view.choices().sizes.unwrap().is_empty());
}

#[test]
fn every_size_the_mouse_can_give_is_drawn() {
    for size in [(80, 22), (80, 30), (116, 24), (120, 40), (200, 60)] {
        for inspects in [false, true] {
            let mut s = some();
            s.size = size;
            if inspects {
                send(&mut s, b"\r");
            }
            let edges = |s: &Snapshot| {
                let hits = s.board_screen().unwrap().hits;
                let of = |hit: Hit| match hit {
                    Hit::Edge(d) => Some(d),
                    _ => None,
                };
                hits.iter().filter_map(|(_, h)| of(*h)).collect::<Vec<_>>()
            };
            // Each to both ends, and all that follow with it there.
            for low in [true, false] {
                for i in 0..edges(&s).len() {
                    let Some(d) = edges(&s).get(i).copied() else {
                        continue;
                    };
                    let to = if low { 0 } else { 999 };
                    let board = s.view.board.as_mut().unwrap();
                    board.sizes.insert(d.edge, d.moved(to));
                    let all = rows(&s);
                    assert_eq!(all.len(), usize::from(size.1));
                    assert!(has(&s, "agents and tasks"), "{size:?} {d:?}");
                }
            }
        }
    }
}

#[test]
fn the_wheel_moves_what_is_under_the_mouse() {
    let mut s = some();
    let events = at(&s, "T1 ");
    mouse(&mut s, 65, events, 'M');
    assert_eq!(panel(&s), Panel::Events);
    let agents = at(&s, "gpt-");
    mouse(&mut s, 65, agents, 'M');
    assert_eq!(panel(&s), Panel::Agents);
    let before = marked(&s);
    mouse(&mut s, 65, agents, 'M');
    assert_ne!(marked(&s), before);
    mouse(&mut s, 64, agents, 'M');
    assert_eq!(marked(&s), before);
    // Over the graphs it does nothing.
    let graphs = at(&s, "computer");
    mouse(&mut s, 65, graphs, 'M');
    assert_eq!((panel(&s), marked(&s)), (Panel::Agents, before));
}

#[test]
fn a_scroll_bar_goes_where_the_mouse_takes_it() {
    let mut s = some();
    s.size = (80, 24);
    let track = |s: &Snapshot| {
        let hits = s.board_screen().unwrap().hits;
        let found = hits.iter().find_map(|(r, h)| match h {
            Hit::Scroll(Some(Panel::Agents), ..) => Some(*r),
            _ => None,
        });
        found.unwrap()
    };
    let r = track(&s);
    let bar = |s: &Snapshot, y: usize| rows(s)[y].ends_with(['╥', '║', '╨']);
    assert!(bar(&s, r.y));
    mouse(&mut s, 0, (r.x, r.y), 'M');
    mouse(&mut s, 32, (r.x, 23), 'M');
    assert!(bar(&s, r.y + r.h - 1) && !bar(&s, r.y));
    assert_eq!(Some(s.view.selected.as_ref().unwrap()), s.picks().last());
    mouse(&mut s, 32, (3, 0), 'M');
    assert_eq!(s.view.selected, s.picks().first().cloned());
    mouse(&mut s, 0, (3, 0), 'm');
}

#[test]
fn the_help_closes_by_a_click_on_the_menu_or_beside_it() {
    let mut s = some();
    let menu = |s: &mut Snapshot, word: &str| {
        let all = rows(s);
        let x = all[39].split(word).next().unwrap();
        assert!(x.len() < all[39].len(), "{word}: {}", all[39]);
        mouse(s, 0, (x.chars().count(), 39), 'M');
    };
    for word in ["F1", "Esc"] {
        menu(&mut s, "F1");
        assert!(s.view.help.is_some());
        menu(&mut s, word);
        assert!(s.view.help.is_none(), "{word}");
    }
    menu(&mut s, "F1");
    let x = rows(&s)[39].split("F10").next().unwrap().chars().count() + 1;
    let quit = format!("\x1b[<0;{x};40M");
    assert!(
        ends(&mut s, quit.as_bytes()),
        "the menu's items work beside it"
    );
    mouse(&mut s, 0, (60, 20), 'M');
    assert!(s.view.help.is_some(), "a click on it leaves it open");
    let before = s.view.selected.clone();
    mouse(&mut s, 0, (0, 3), 'M');
    assert!(s.view.help.is_none(), "one beside it closes it");
    assert_eq!(s.view.selected, before, "and does nothing else");
}

/// A click beside the form of a record closes it as Escape does, and asks
/// first when a reason would be lost.
#[test]
fn a_records_form_closes_by_a_click_beside_it() {
    let mut s = some();
    s.view.selected = Some(Pick::Provider("Claude (Anthropic)".into()));
    send(&mut s, b"f");
    assert!(has(&s, "a run's record") && has(&s, "Enter saves, Esc closes"));
    click(&mut s, "a run's record");
    assert!(s.view.form.is_some(), "a click on it leaves it open");
    mouse(&mut s, 0, (0, 0), 'M');
    assert!(s.view.form.is_none());
    send(&mut s, b"fslow");
    mouse(&mut s, 0, (0, 0), 'M');
    assert!(has(&s, "would be lost") && s.view.form.is_some());
    // Up chooses another run, but no key does anything before the answer.
    send(&mut s, RIGHT);
    assert!(has(&s, "Reason: slow_") && !has(&s, "would be lost"));
    for _ in 0..2 {
        mouse(&mut s, 0, (0, 0), 'M');
    }
    assert!(s.view.form.is_none());
}

#[test]
fn the_colours_open_and_change_by_mouse() {
    let mut s = some();
    click(&mut s, "theme btop");
    assert!(has(&s, "Enter keeps"));
    click(&mut s, "high contrast");
    let theme = |s: &Snapshot| panels::THEMES[s.view.board.as_ref().unwrap().theme].name;
    assert_eq!(theme(&s), "high contrast");
    assert!(has(&s, "Enter keeps"));
    click(&mut s, "computer");
    assert!(!has(&s, "Enter keeps"));
    assert_eq!(theme(&s), "high contrast");
}

#[test]
fn the_inspector_names_the_four_times_of_a_job() {
    let s = some();
    let job = super::super::runs::Run {
        id: "7".into(),
        began: Some(s.now - chrono::Duration::minutes(85)),
        elapsed: Some(85 * 60),
        worked: Some(47 * 60 + 12),
        cpu_ms: Some(12 * 60_000),
        waits: true,
        ..Default::default()
    };
    let told = |job: &super::super::runs::Run| {
        let facts = s.inspected_job(job, Some(&Now::of(&s))).facts;
        let names = ["Real time", "CPU time", "Worked", "Rested"];
        let of = |name: &str| facts.iter().find(|f| f.0 == name).map(|f| f.1.clone());
        names.map(|name| of(name).unwrap_or_default())
    };
    let rested = "37m48s, waits for a command it started";
    assert_eq!(told(&job), ["1h25m", "12m", "47m12s", rested]);
    // Inside another process, and with no log that tells its turns.
    let inside = super::super::runs::Run {
        worked: None,
        cpu_ms: None,
        waits: false,
        ..job.clone()
    };
    assert_eq!(told(&inside), ["1h25m", "-", "-", "-"]);
    // A conversation in an app tells when it last changed, on its second
    // line: it is no real time.
    let chat = super::super::runs::Run {
        began: None,
        elapsed: Some(59),
        ..inside
    };
    assert_eq!(told(&chat)[0], "-");
    assert_eq!(s.more(&chat), "changed 59s ago");
}

#[test]
fn the_panels_have_admin_mode_through_the_same_code() {
    let mut s = some();
    assert!(has(&s, "F12 Admin"));
    assert!(!has(&s, "ADMIN"));
    // Without the rights F12 has the system asked, here too, and nothing
    // is on before its answer.
    s.admin.asks = true;
    let f12 = keys::code(keys::Act::Admin).unwrap();
    assert!(!s.handle(f12, Path::new(LOGS)));
    assert!(
        has(&s, "Admin mode: the system asks for"),
        "{:#?}",
        rows(&s)
    );
    assert!(s.view.ask && !has(&s, "ADMIN"));
    s.view.ask = false;
    s.admin = super::super::admin::tests::reading();
    let head = rows(&s)[0].clone();
    assert!(head.starts_with(" Aeon  ADMIN  17 DEC 26"), "{head}");
    assert!(!s.handle(f12, Path::new(LOGS)));
    assert!(!has(&s, "ADMIN"));
    assert_eq!(s.view.admin, Some(false));
}

#[test]
fn the_agents_part_of_the_disks_is_exact_with_what_admin_mode_counts() {
    use crate::machine::{Disk, Load, Reading, Use};
    use crate::observe::admin::Shown;
    let moved = |bytes: f64| Use {
        read: Some(bytes),
        written: Some(bytes),
        ..Use::default()
    };
    let reading = || {
        let load = Load {
            disks: vec![Disk {
                busy: Some(0.5),
                ..Disk::default()
            }],
            // Of what programs read and write the agents have half.
            agents: moved(100.),
            others: moved(100.),
            ..Load::default()
        };
        Arc::new(Reading {
            load: Some(load),
            ..Reading::default()
        })
    };
    let figures = |s: &Snapshot| {
        let halves = &s.view.board.as_ref().unwrap().meters[2].halves;
        halves.each_ref().map(|h| h.figure.clone())
    };
    let near = ["≈25%", "≈25%"];
    let mut s = some();
    s.sample(reading());
    assert_eq!(figures(&s), near);
    // Of the 8.2 MB that reached a disk the agents' processes have 4.2:
    // counted, not near.
    s.admin = super::super::admin::tests::reading();
    s.sample(reading());
    assert_eq!(figures(&s), ["26%", "24%"]);
    // Without the disks' bytes, before the second reading or with the
    // readings off: as it was.
    let changes: [fn(&mut Shown); 3] = [|a| a.disk = false, |a| a.secs = 0., |a| a.on = false];
    for change in changes {
        change(&mut s.admin);
        s.sample(reading());
        assert_eq!(figures(&s), near);
        s.admin = super::super::admin::tests::reading();
    }
}
