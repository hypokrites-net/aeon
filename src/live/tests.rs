// SPDX-License-Identifier: BSD-3-Clause
use super::{
    look::{first_rows, mark_live, offline},
    *,
};
use feed::{Cost, Reported};
use std::path::Path;

#[test]
fn a_snapshot_is_replayed_only_when_its_variable_holds_one() {
    let at = |value: &'static str| {
        replayed(move |key| (key == "AEON_PROCESS_SNAPSHOT").then(|| value.into())).unwrap()
    };
    assert_eq!(at("[]").as_deref(), Some("[]"));
    assert_eq!(at(""), None);
    assert_eq!(replayed(|_| None).unwrap(), None);
}

#[test]
fn quitting_the_resident_says_how_many_runs_go_on() {
    assert_eq!(quit_said(true, 0), "Aeon in the background has ended");
    assert_eq!(
        quit_said(true, 1),
        "Aeon in the background has ended; 1 run goes on"
    );
    assert_eq!(
        quit_said(false, 3),
        "Aeon is not running in the background; 3 runs go on"
    );
}

#[test]
fn a_relay_says_what_its_terminal_can_show() {
    let of = |vars: &'static [(&str, &str)]| {
        let var = |name: &str| vars.iter().find(|(n, _)| *n == name);
        let face = face(|name| var(name).map(|(_, v)| (*v).into()), false);
        (face.colours, face.shade, face.signs)
    };
    let full = &[
        ("TERM", "xterm-256color"),
        ("COLORTERM", "truecolor"),
        ("LANG", "en_US.UTF-8"),
    ];
    assert_eq!(of(full), (3, 2, true));
    assert!(!of(&full[..1]).2);
    assert_eq!(of(&[("TERM", "linux"), ("LANG", "C.UTF-8")]).0, 0);
    let (colours, shade, _) = of(&[("TERM", "xterm"), ("NO_COLOR", "1"), ("LANG", "C.UTF-8")]);
    assert_eq!((colours, shade), (1, 0));
}

#[test]
fn what_is_told_to_end_gets_its_time_from_then_and_no_more() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    // Not before it is told, however long that takes.
    let asked = AtomicUsize::new(0);
    let limit = std::time::Duration::from_millis(1);
    overdue(|| asked.fetch_add(1, Ordering::SeqCst) == 3, limit);
    assert_eq!(asked.into_inner(), 4);
    // With the second for the readings of the machine it is over before
    // Windows is answered, and within the five that are promised.
    assert!(END + std::time::Duration::from_secs(1) < interrupt::ANSWER);
    assert!(interrupt::ANSWER < std::time::Duration::from_secs(5));
}

#[test]
fn a_ledger_that_cannot_be_read_is_said() {
    let root = crate::scratch::test_dir("live-unread");
    assert_eq!(super::look::strikes(Some(&root)).1, None);
    let file = crate::store::ledger_dir(&root).join("a.jsonl");
    std::fs::create_dir_all(&file).unwrap();
    let (none, why) = super::look::strikes(Some(&root));
    assert!(none.is_none());
    let why = why.unwrap();
    assert!(why.starts_with("the ledger cannot be read: "), "{why}");
}

#[test]
fn a_chain_that_is_not_whole_is_a_line_of_its_own() {
    let mut s = empty_snapshot();
    assert!(!render(&s).0.contains("WARNING"));
    s.chain = Some("the ledger's chain is broken: changed\u{1b}[2J".into());
    let frame = render(&s).0;
    assert!(
        frame.contains("WARNING the ledger's chain is broken: changed"),
        "{frame}"
    );
    assert!(!frame.contains("changed\u{1b}"));
}

#[test]
fn what_is_wrong_in_the_settings_is_a_line_of_its_own() {
    let mut s = empty_snapshot();
    s.view.warning = Some("line 3: there is no \"foldr\"\u{1b}[2J".into());
    let frame = render(&s).0;
    assert!(
        frame.contains("WARNING line 3: there is no \"foldr\""),
        "{frame}"
    );
    assert!(!frame.contains("\"foldr\"\u{1b}"));
}

/// What runs is never hidden, whatever the settings leave out.
#[test]
fn a_provider_that_the_settings_leave_out_shows_only_while_it_runs() {
    let home = crate::scratch::test_dir("live-shown");
    let text = "[providers]\nshow = grok\naccount-grok = work";
    let _trial = crate::settings::tests::trial(&home, text);
    let at = "2026-12-17T11:00:00Z";
    let mut s = fed(&[(7, "Codex", "codex", None, None, Some("T1"), at)], &[]);
    let all = table(&s);
    assert!(
        all.contains("Codex (OpenAI)") && all.contains("Grok (xAI)"),
        "{all}"
    );
    assert!(
        !all.contains("Claude (") && !all.contains("OpenRouter"),
        "{all}"
    );
    let all = table(&empty_snapshot());
    assert!(
        all.contains("Grok (xAI)") && !all.contains("Codex ("),
        "{all}"
    );
    // What the user calls the account stands in the details.
    s.view.selected = Some(provider("Grok (xAI)"));
    s.view.detail = Some(Vec::new());
    s.refresh_detail();
    let detail = s.view.detail.clone().unwrap();
    assert!(detail.contains(&"Account work".to_owned()), "{detail:?}");
}

#[test]
fn a_command_beside_an_open_view_leaves_the_rows_it_reads() {
    let dir = crate::scratch::test_dir("live-two");
    let mut store = crate::instances::Store::open(&dir).unwrap();
    for pid in [7, 8] {
        let i = crate::Instance {
            pid,
            agent: "Codex".into(),
            client: "codex".into(),
            task: Some(format!("T{pid}")),
            ..Default::default()
        };
        store.record(&i, None, "2026-12-17T11:00:00Z").unwrap();
    }
    let pids =
        |rows: &[crate::instances::LiveRow]| -> Vec<_> { rows.iter().map(|r| r.pid).collect() };
    // It shows only what it knows to run, and changes nothing.
    let rows = first_rows(false, &[7], &store).unwrap().1;
    assert_eq!(pids(&rows), [7]);
    assert_eq!(pids(&store.live().unwrap()), [7, 8]);
    // A view that starts clears away what ended without one.
    let rows = first_rows(true, &[7], &store).unwrap().1;
    assert_eq!(pids(&rows), [7]);
    assert_eq!(pids(&store.live().unwrap()), [7]);
}

#[test]
fn offline_tree() {
    let frame = offline(r#"[[7,null,50,"codex",10],[9,7,51,"editor",20]]"#).unwrap();
    assert_eq!(frame.trees.len(), 1);
    assert_eq!(
        frame.trees.values().next().unwrap().1.resident_bytes.value,
        Some(30)
    );
    assert!(offline("invalid").is_err());
    assert!(offline(r#"[[7,null,1,"a",1],[7,null,2,"b",2]]"#).is_err());
}
pub(in crate::live) fn empty_snapshot() -> Snapshot {
    let now = "2026-12-17T12:00:00Z".parse().unwrap();
    Snapshot {
        agents: Some(crate::Frame::default()),
        now,
        ..Snapshot::unread((80, 24))
    }
}

/// One recorded instance: pid, agent, client, model, effort, task, at.
pub(in crate::live) type Seen<'a> = (
    u32,
    &'a str,
    &'a str,
    Option<&'a str>,
    Option<&'a str>,
    Option<&'a str>,
    &'a str,
);

/// A snapshot fed through a real instance store in a temp dir: the
/// instances are recorded, `exited` pids leave, and the view reads
/// the store back as `aeon top` does.
pub(in crate::live) fn fed(seen: &[Seen], exited: &[u32]) -> Snapshot {
    thread_local! {
        /// What the store gave for the same rows before: opening one takes
        /// long, and some tests need the same view many times.
        static READ: RefCell<BTreeMap<String, Kept>> = const { RefCell::new(BTreeMap::new()) };
    }
    type Kept = (
        Vec<crate::instances::AgentRow>,
        Vec<crate::instances::LiveRow>,
    );
    let key = format!("{seen:?} {exited:?}");
    if let Some((recorded, live)) = READ.with_borrow(|all| all.get(&key).cloned()) {
        let mut s = empty_snapshot();
        (s.recorded, s.live) = (recorded, live);
        return s;
    }
    let dir = crate::scratch::test_dir("live-fed");
    let mut store = crate::instances::Store::open(&dir).unwrap();
    for &(pid, agent, client, model, effort, task, at) in seen {
        let routed = agent.ends_with("-OR");
        let i = crate::Instance {
            pid,
            agent: agent.into(),
            client: client.into(),
            model: model.map(Into::into),
            effort: effort.map(Into::into),
            task: task.map(Into::into),
            evidence: if routed {
                vec!["net openrouter.ai".into()]
            } else {
                vec![]
            },
        };
        assert!(store.record(&i, None, at).unwrap(), "{agent}");
    }
    for &pid in exited {
        store.exit(pid).unwrap();
    }
    let mut s = empty_snapshot();
    (s.recorded, s.live) = feed::read_store(&store).unwrap();
    drop(store);
    std::fs::remove_dir_all(&dir).unwrap();
    let kept = (s.recorded.clone(), s.live.clone());
    READ.with_borrow_mut(|all| all.insert(key, kept));
    s
}

/// The planning fixture: four live workers, two finished elsewhere.
fn planning() -> Snapshot {
    let mut s = fed(
        &[
            (
                1,
                "Codex",
                "codex",
                None,
                None,
                Some("T304"),
                "2026-12-17T11:00:00Z",
            ),
            (
                2,
                "Grok",
                "grok",
                None,
                None,
                Some("T305"),
                "2026-12-17T11:50:00Z",
            ),
            (
                3,
                "Claude",
                "claude",
                None,
                None,
                Some("T306"),
                "2026-12-17T11:30:00Z",
            ),
            (
                4,
                "GLM-OR",
                "aider",
                None,
                None,
                Some("T307"),
                "2026-12-17T11:55:00Z",
            ),
        ],
        &[],
    );
    s.idle = BTreeMap::from([(1, 5), (2, 600), (3, 1800), (4, 3300)]);
    s.size = (100, 24);
    s.outcomes = outcomes::tests::day(s.now, [1, 1, 0, 0]);
    let r = |stage: &str| Reported {
        stage: Some(stage.into()),
        ..Default::default()
    };
    s.reported = BTreeMap::from([
        (
            "T304".into(),
            Reported {
                input_tokens: Some(90),
                output_tokens: Some(12),
                cost: Some(Cost::Exact(0.13)),
                ..r("TASK_STATE_WORKING")
            },
        ),
        (
            "T307".into(),
            Reported {
                project: Some("Zeta".into()),
                input_tokens: Some(30),
                output_tokens: Some(2),
                cost: Some(Cost::Exact(0.42)),
                ..r("dev.cdevents.change.created.0.4.0")
            },
        ),
        ("T300".into(), r("dev.cdevents.change.merged.0.3.0")),
        ("T301".into(), r("TASK_STATE_FAILED")),
        ("T302".into(), r("liminal.unknown")),
    ]);
    s
}

#[test]
fn a_job_is_selected_and_opens_its_detail() {
    let mut s = planning();
    s.reconcile();
    let logs = Path::new("tests/fixtures/top");
    for key in *b"jjj" {
        assert!(!s.handle(key, logs));
    }
    assert_eq!(s.view.selected, Some(job("Codex (OpenAI)", "1")));
    let frame = render(&s).0;
    assert!(
        frame.contains("> T304  Codex·model not reported"),
        "{frame}"
    );
    s.handle(b'\r', logs);
    let detail = render(&s).0;
    for part in [
        "T304  ",
        "Kind T304 (its task ID)",
        "State running  tokens 90:12",
        "Real time 1h00m  CPU time -  worked -  rested -",
        "idle 5s",
        "cost $0.13",
    ] {
        assert!(detail.contains(part), "{part}: {detail}");
    }
    s.handle(b'\r', logs);
    assert!(table(&s).contains("> T304"));
}

/// The rows on screen, the key bar's reverse video as brackets.
pub(in crate::live) fn shown(s: &Snapshot) -> Vec<String> {
    let frame = render(s)
        .0
        .replace("\u{1b}[7m", "[")
        .replace("\u{1b}[27m", "]")
        // The letters of the counts.
        .replace("\u{1b}[1;4m", "")
        .replace("\u{1b}[22;24m", "");
    let last = frame.rfind("\r\n").map_or(0, |at| at + 2);
    // What the bar dims has no brackets.
    let bar = frame[last..]
        .replace("\u{1b}[2m", "")
        .replace("\u{1b}[22m", "");
    let frame = format!("{}{bar}", &frame[..last]);
    frame.split("\r\n").map(str::to_owned).collect()
}

/// The rows above the key bar, without the fold marks.
pub(in crate::live) fn table(s: &Snapshot) -> String {
    let rows = shown(s).into_iter().filter(|l| !l.starts_with("F1["));
    let rows: Vec<_> = rows.map(|l| flat(&l, jobs::marks(s))).collect();
    rows.join("\n").trim_end().to_owned()
}

/// A row as a plain print has it, without the `marks` cells.
pub(in crate::live) fn flat(line: &str, marks: usize) -> String {
    let signs = ["[-]", "[+]", "   ", "-", "+", " "];
    let own = |sign: &&str| sign.len() + 2 == marks && line.get(1..=sign.len()) == Some(sign);
    match (signs.iter().any(own), line.chars().next()) {
        (true, Some('>')) => format!("> {}", &line[marks..]),
        (true, Some(' ')) => line[marks..].to_owned(),
        _ => line.to_owned(),
    }
}

/// The selection of a job row.
pub(in crate::live) fn job(provider: &str, id: &str) -> jobs::Pick {
    jobs::Pick::Job(provider.into(), id.into())
}

fn provider(name: &str) -> jobs::Pick {
    jobs::Pick::Provider(name.into())
}

fn squeezed(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn planning_frame() {
    let s = planning();
    let frame = table(&s);
    let lines: Vec<_> = frame.lines().map(squeezed).collect();
    assert_eq!(
        lines,
        [
            "Aeon 17 DEC 26 12:00:00 UTC CPU - MEM - - 2000ms + landed 1 failed 1",
            "AGENT PROVIDER BALANCE PACE CPU RSS FILES LOAD PROCS",
            "Claude (Anthropic) unknown unknown",
            "T306 Claude·model not reported stalled 30m00s",
            "Codex (OpenAI) unknown unknown",
            "T304 Codex·model not reported running 1h00m",
            "tokens 90:12",
            "Gemini-AG (Google) unknown unknown",
            "Grok (xAI) unknown unknown",
            "T305 Grok·model not reported quiet 10m00s",
            "OpenRouter unknown -",
            "T307 GLM-OR·model not reported finished-unreviewed 5m00s",
            "tokens 30:2",
        ]
    );
}

#[test]
fn recorded_readings_feed_balance_and_pace() {
    let dir = crate::scratch::test_dir("live-readings");
    let words = |w: &[&str]| w.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    crate::store::record::run(
        &dir,
        &words(&[
            "probe",
            "--agent",
            "Claude",
            "--window",
            "weekly",
            "--used-pct",
            "40",
            "--resets-at",
            "2026-12-21T00:00:00Z",
            "--at",
            "2026-12-17T11:45:00Z",
        ]),
    )
    .unwrap();
    let mut s = planning();
    let line = |s: &Snapshot| {
        table(s)
            .lines()
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .find(|l| l.starts_with("Claude (Anthropic)"))
            .unwrap()
    };
    assert_eq!(line(&s), "Claude (Anthropic) unknown unknown");
    s.readings = crate::store::readings(&dir, s.now);
    // 3.5 of 7 days gone: the target is 49%, 40% used is behind.
    assert_eq!(line(&s), "Claude (Anthropic) 60% behind");
    // Read 15 minutes ago: nothing extra. After 20 the second line says so.
    let second = |s: &Snapshot| {
        let text = table(s);
        let mut lines = text
            .lines()
            .skip_while(|l| !l.contains("Claude (Anthropic)"));
        lines.nth(1).unwrap_or_default().trim().to_owned()
    };
    assert!(!second(&s).contains("read "), "{}", second(&s));
    s.now += chrono::Duration::hours(2);
    s.readings = crate::store::readings(&dir, s.now);
    assert!(line(&s).starts_with("Claude (Anthropic) 60% "));
    assert_eq!(second(&s), "read 2h ago");
    // Past its reset it is no balance any more.
    s.now += chrono::Duration::days(4);
    s.readings = crate::store::readings(&dir, s.now);
    assert_eq!(line(&s), "Claude (Anthropic) unknown unknown");
    assert_eq!(second(&s), "last good: 40% used, 4d ago");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_failed_probe_keeps_balance_and_pace_and_says_so_beneath() {
    let dir = crate::scratch::test_dir("live-refused");
    let add = |line: &str| {
        let serde_json::Value::Object(event) = serde_json::from_str(line).unwrap() else {
            panic!("{line}");
        };
        crate::store::record::append(&dir, event).unwrap();
    };
    add(
        r#"{"event":"probe","agent":"Grok","window":"weekly","used_pct":3,"resets_at":"2026-12-24T08:00:00Z","ts":"2026-12-17T10:00:00Z"}"#,
    );
    add(
        r#"{"event":"probe","agent":"Grok","window":"weekly","failed":"refused","ts":"2026-12-17T11:59:00Z"}"#,
    );
    add(
        r#"{"event":"balance","agent":"OpenRouter","usd_remaining":50,"note":"opening","ts":"2026-12-17T11:58:00Z"}"#,
    );
    add(
        r#"{"event":"probe","agent":"OpenRouter","window":"weekly","failed":"refused","ts":"2026-12-17T11:59:00Z"}"#,
    );
    let mut s = planning();
    s.readings = crate::store::readings(&dir, s.now);
    for width in [80, 110] {
        s.size = (width, 24);
        let lines = shown(&s);
        let two = |name: &str| {
            let at = lines.iter().position(|l| l.contains(name)).unwrap();
            let words: Vec<_> = lines[at].split_whitespace().skip(1).collect();
            (words.join(" "), lines[at + 1].trim())
        };
        let grok = ("Grok (xAI) 97% on time", "read 2h ago, probe failed");
        assert_eq!(two("Grok (xAI)"), (grok.0.to_owned(), grok.1), "{width}");
        let router = ("OpenRouter $50.00 -", "read 2m ago, probe failed");
        assert_eq!(
            two("OpenRouter"),
            (router.0.to_owned(), router.1),
            "{width}"
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_recorded_openrouter_balance_shows_on_its_row() {
    let dir = crate::scratch::test_dir("live-credits");
    let record = |agent: &str, usd: &str, note: &str, at: &str| {
        let words = ["balance", "--agent", agent, "--usd-remaining", usd];
        let words = words.into_iter().chain(["--note", note, "--at", at]);
        crate::store::record::run(&dir, &words.map(str::to_owned).collect::<Vec<_>>()).unwrap();
    };
    let mut s = planning();
    let line = |s: &Snapshot| {
        table(s)
            .lines()
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .find(|l| l.starts_with("OpenRouter"))
            .unwrap()
    };
    // Pay as you go has no pace, with a balance or without.
    assert_eq!(line(&s), "OpenRouter unknown -");
    record("OpenRouter", "50", "opening", "2026-12-15T12:00:00Z");
    s.readings = crate::store::readings(&dir, s.now);
    assert_eq!(line(&s), "OpenRouter $50.00 -");
    // A client's own reading is of the same account: $10 in two days.
    record("DeepSeek-OR", "40", "after a run", "2026-12-17T11:00:00Z");
    s.readings = crate::store::readings(&dir, s.now);
    assert_eq!(line(&s), "OpenRouter $40.00 -");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn golden_frame_from_store_data() {
    let s = planning();
    // The exact frame, spacing included, from store rows and reported events.
    let mut golden = vec![
        "Aeon  17 DEC 26  12:00:00 UTC  CPU -  MEM -  - 2000ms +  landed 1  failed 1",
        "AGENT PROVIDER              BALANCE     PACE     CPU       RSS  FILES   LOAD  PROCS",
        " [-] Claude (Anthropic)     unknown  unknown",
        "       T306  Claude·model not reported  stalled  30m00s",
        " [-] Codex (OpenAI)         unknown  unknown",
        "       T304  Codex·model not reported  running  1h00m",
        "         tokens 90:12",
        "     Gemini-AG (Google)     unknown  unknown",
        " [-] Grok (xAI)             unknown  unknown",
        "       T305  Grok·model not reported  quiet  10m00s",
        " [-] OpenRouter             unknown        -",
        "       T307  GLM-OR·model not reported  finished-unreviewed  5m00s",
        "         tokens 30:2",
    ];
    assert_eq!(s.size, (100, 24));
    golden.resize(23, "");
    let bar =
        "F1[ Help ] F2[ Search ] F4[ View ] F9[ Pause ] F12[ Admin ] +/-[ 2000ms ] F10[ Quit ] ";
    golden.push(bar);
    assert_eq!(shown(&s), golden);
}

#[test]
fn a_routed_model_row_is_its_label_alone_like_every_other() {
    let at = "2026-12-17T11:55:00Z";
    let model = Some("z-ai/glm-a-long-model-name-1214");
    let mut s = fed(
        &[(4, "GLM-OR", "aider", model, Some("medium"), None, at)],
        &[],
    );
    s.size = (100, 24);
    let frame = table(&s);
    let row = frame.lines().find(|l| l.contains("glm-a-long")).unwrap();
    assert_eq!(row, "  GLM-OR·glm-a-long-model-name-1214·medium");
}

#[test]
fn view_opens_no_path_under_the_current_directory() {
    // The view reads the store in the state dir, the OS and agents' own
    // session data; nothing relative to the working directory.
    for (name, src) in [
        ("live.rs", include_str!("../live.rs")),
        ("look.rs", include_str!("look.rs")),
        ("screen.rs", include_str!("screen.rs")),
        ("panes.rs", include_str!("panes.rs")),
        ("runs.rs", include_str!("runs.rs")),
        ("detail.rs", include_str!("detail.rs")),
        ("feed.rs", include_str!("feed.rs")),
        ("outcomes.rs", include_str!("outcomes.rs")),
        ("watch.rs", include_str!("watch.rs")),
        ("errand.rs", include_str!("errand.rs")),
    ] {
        let code = src.split("#[cfg(test)]").next().unwrap();
        for relative in [
            "Path::new(\".\")",
            "Path::new(\"logs\")",
            "Path::new(\"ledger\")",
            "read_ledger",
            "ledger::quota::read",
            "current_dir()",
            "ledger::Ledger",
        ] {
            assert!(!code.contains(relative), "{name} uses {relative}");
        }
    }
}

#[test]
fn worker_line_reads_the_event_log() {
    let dir = crate::scratch::test_dir("live-events");
    let log = dir.join("events.jsonl");
    let events = [
        serde_json::json!({"type": crate::protocol::a2a::STATUS_TYPE, "lmtask": "T1347q",
            "lmproject": "Zeta", "data": {"status": {"state": "TASK_STATE_COMPLETED"}}}),
        serde_json::json!({"type": crate::protocol::cdevents::CHANGE_CREATED, "lmtask": "T1347q",
            "data": {"customData": {"gen_ai.usage.input_tokens": 251004,
            "gen_ai.usage.output_tokens": 52873}}}),
        serde_json::json!({"type": "org.example.future", "lmtask": "T9", "data": {}}),
    ];
    let text: String = events.iter().map(|e| format!("{e}\n")).collect();
    std::fs::write(&log, text).unwrap();
    let mut s = fed(
        &[
            (
                1,
                "Codex",
                "codex",
                None,
                None,
                Some("T1347q"),
                "2026-12-17T11:58:26Z",
            ),
            (
                2,
                "Codex",
                "codex",
                None,
                None,
                Some("T9"),
                "2026-12-17T11:58:26Z",
            ),
        ],
        &[],
    );
    s.size = (120, 24);
    s.idle = BTreeMap::from([(1, 75), (2, 75)]);
    s.reported = feed::collect(&feed::Events::read(&dir), &s.live);
    let frame = table(&s);
    let under: Vec<_> = frame.lines().filter(|l| l.starts_with(' ')).collect();
    assert_eq!(
        under,
        [
            // Nothing more is known of T9, so it has no second line.
            "  T9  Codex·model not reported  running  1m34s",
            "  T1347q  Codex·model not reported  finished-unreviewed  1m34s",
            "    tokens 251004:52873",
        ],
        "{frame}"
    );
    // All its events report is in the detail.
    s.view.selected = Some(job("Codex (OpenAI)", "1"));
    s.view.detail = Some(vec![]);
    s.load_detail(Path::new("tests/fixtures/top"));
    let detail = table(&s);
    assert!(
        detail.contains(
            "T1347q::Zeta  finished-unreviewed  1m34s  idle 1m15s  load -  tokens 251004:52873  cost -"
        ),
        "{detail}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn screen_shows_no_ranking() {
    // Owner 2026-12-20: Aeon monitors and controls; ranking lives in the brief.
    let s = planning();
    let (frame, _) = render(&s);
    for word in ["podium", "rank", "σ", " z ", "value %", "1st", "2nd", "3rd"] {
        assert!(!frame.contains(word), "ranking {word:?} on the live screen");
    }
}

#[test]
fn escapes_are_masked_and_clipping_is_safe() {
    let mut s = fed(
        &[(
            1,
            "A\u{1b}[J",
            "claude",
            Some("m"),
            Some("low"),
            Some("T1\u{1b}[J"),
            "2026-12-17T11:59:00Z",
        )],
        &[],
    );
    let frame = table(&s);
    assert!(!frame.contains('\x1b'), "{frame}");
    assert!(frame.contains("A?[J·m·low"), "{frame}");
    s.size = (5, 1);
    s.offset = 100;
    let (clipped, offset) = render(&s);
    assert!(offset < 100 && clipped.chars().count() <= 4);
}

#[test]
fn live_model_tree_groups_by_version_and_effort() {
    let astra = Some("openai/gpt-6.3-astra");
    let mut s = fed(
        &[
            (
                5,
                "Codex",
                "codex",
                astra,
                Some("low"),
                None,
                "2026-12-17T10:10:00Z",
            ),
            (
                1,
                "Codex",
                "codex",
                astra,
                Some("high"),
                Some("T11"),
                "2026-12-17T11:58:00Z",
            ),
            (
                2,
                "Codex",
                "codex",
                astra,
                Some("low"),
                Some("T12"),
                "2026-12-17T11:50:00Z",
            ),
            (
                3,
                "Codex",
                "codex",
                None,
                None,
                Some("T13"),
                "2026-12-17T11:59:00Z",
            ),
        ],
        &[5],
    );
    s.idle = BTreeMap::from([(1, 0), (2, 600), (3, 0)]);
    s.view.filter = "codex".into();
    let frame = table(&s);
    let lines: Vec<_> = frame.lines().map(squeezed).skip(3).collect();
    assert_eq!(
        lines,
        [
            "Codex (OpenAI) unknown unknown",
            "T13 Codex·model not reported running 1m00s",
            "Codex·gpt-6.3-astra·high",
            "T11 running 2m00s",
            "Codex·gpt-6.3-astra·low",
            "T12 quiet 10m00s",
        ],
        "{frame}"
    );
    assert!(!frame.contains("·?"));
    assert!(frame.lines().nth(6).unwrap().starts_with("    T11"));
    assert!(!send(&mut s, b"/co\r"));
    assert!(!render(&s).0.contains("No matching agents"));
    s.size = (32, 2);
    assert!(!render(&s).0.contains("T11"));
    for _ in 0..10 {
        assert!(!send(&mut s, b"J"));
        s.reconcile();
        if render(&s).0.contains("T11") {
            return;
        }
    }
    panic!("live task was not reachable by scrolling");
}

#[test]
fn openrouter_clients_share_one_row() {
    let at = "2026-12-17T11:10:00Z";
    let deepseek = Some("openrouter/deepseek/deepseek-v4.1-flash");
    let glm = Some("z-ai/glm");
    let s = fed(
        &[
            (
                1,
                "DeepSeek-OR",
                "aider",
                deepseek,
                Some("medium"),
                None,
                at,
            ),
            (2, "GLM-OR", "aider", glm, Some("none"), None, at),
        ],
        &[],
    );
    let frame = table(&s);
    assert_eq!(frame.matches("OpenRouter").count(), 1, "{frame}");
    assert!(
        frame
            .lines()
            .any(|l| l.starts_with("  DeepSeek-OR·deepseek-v4.1-flash·medium")),
        "{frame}"
    );
    assert!(frame.contains("GLM-OR·glm·none"), "{frame}");
}

#[test]
fn tiers_and_clients_share_plans() {
    let at = "2026-12-17T11:59:00Z";
    let s = fed(
        &[
            (
                1,
                "Codex-Sol",
                "codex",
                Some("gpt-6.2-sol"),
                Some("high"),
                Some("T1"),
                at,
            ),
            (
                2,
                "Haiku",
                "claude",
                Some("haiku"),
                Some("low"),
                Some("T2"),
                at,
            ),
            (
                3,
                "Gemma-OR",
                "aider",
                Some("gemma-4"),
                Some("none"),
                Some("T3"),
                at,
            ),
            (
                4,
                "Flint-OR",
                "aider",
                Some("flint:free"),
                Some("none"),
                Some("T4"),
                at,
            ),
        ],
        &[],
    );
    let frame = table(&s);
    let mut plan = "";
    let mut found = Vec::new();
    for line in frame.lines() {
        if !line.starts_with(' ') {
            plan = line.split_whitespace().next().unwrap();
        }
        if line.contains('·') {
            found.push((plan, line.split_whitespace().next().unwrap()));
        }
    }
    assert_eq!(
        found,
        [
            ("Claude", "Haiku·haiku·low"),
            ("Codex", "Codex-Sol·gpt-6.2-sol·high"),
            ("OpenRouter", "Flint-OR·flint:free·none"),
            ("OpenRouter", "Gemma-OR·gemma-4·none")
        ],
        "{frame}"
    );
    for task in ["T1", "T2", "T3", "T4"] {
        assert!(frame.contains(task));
    }
}

#[test]
fn signs_beyond_ascii_only_where_the_terminal_has_them() {
    for (vars, shows) in [
        (&[][..], false),
        (&[("WT_SESSION", "x")], true),
        (&[("TERM_PROGRAM", "vscode")], true),
        (&[("COLORTERM", "truecolor"), ("LANG", "C")], true),
        (&[("LANG", "en_US.UTF-8"), ("TERM", "xterm")], true),
        (&[("LANG", "en_US.UTF-8"), ("TERM", "linux")], false),
        (&[("LANG", "C.utf8"), ("LC_ALL", "C")], false),
        (&[("LANG", "C.utf8"), ("LC_ALL", "")], true),
    ] {
        let var = |name: &str| {
            let found = vars.iter().find(|(n, _)| *n == name);
            found.map(|(_, v)| v.to_string())
        };
        assert_eq!(beyond_ascii(var), shows, "{vars:?}");
    }
}

#[test]
fn exits_and_unwind() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let restored = AtomicBool::new(false);
    let result = std::panic::catch_unwind(|| {
        let _guard = Screen(|| restored.store(true, Ordering::Relaxed));
        panic!("interrupted frame");
    });
    assert!(result.is_err());
    assert!(restored.load(Ordering::Relaxed));
}

#[test]
fn label_keeps_ascii_and_space_and_masks_other_chars() {
    assert_eq!(label("Aa0~", 4), "Aa0~");
    assert_eq!(label("a b", 3), "a b");
    assert_eq!(label("a\u{e9}b", 3), "a?b");
    assert_eq!(label("a\nb\u{7f}c", 3), "a?b");
    assert_eq!(label("\u{1f600}ab", 2), "?a");
    assert_eq!(label("abcdef", 3), "abc");
    assert_eq!(label("abcdef", 0), "");
}

#[test]
fn only_recognised_agents_and_live_tasks_show() {
    let mut s = fed(
        &[(
            7,
            "Codex",
            "codex",
            None,
            None,
            Some("T304"),
            "2026-12-17T11:00:00Z",
        )],
        &[7],
    );
    let frame = render(&s).0;
    assert!(
        frame.contains("Codex (OpenAI)") && !frame.contains("T304"),
        "{frame}"
    );
    // A process of an agent never recorded still runs: it is a job.
    let mut sample = crate::Snapshot::default();
    sample.processes.insert(
        9,
        crate::ProcessSample {
            entry: crate::recognize("grok", &[]),
            ..Default::default()
        },
    );
    s.agents = Some(crate::Reducer::default().reduce(sample));
    let frame = render(&s).0;
    assert!(frame.contains("  -  Grok·model not reported"), "{frame}");
}

pub(in crate::live) fn process_fixture() -> Snapshot {
    use crate::{CpuTicks, ProcessSample, Reducer, recognize};
    let at = "2026-12-17T11:59:55Z";
    let mut s = fed(
        &[
            (7, "Codex", "codex", None, None, Some("Ta"), at),
            (8, "Grok", "grok", None, None, Some("Tb"), at),
        ],
        &[],
    );
    for task in ["Ta", "Tb"] {
        s.reported.insert(task.into(), Reported::default());
    }
    let mut reducer = Reducer::default();
    for second in 1..=2 {
        let mut sample = crate::Snapshot {
            monotonic: std::time::Duration::from_secs(second),
            process_ticks_per_second: 100,
            ..Default::default()
        };
        sample.host.logical_cpus = 2;
        for (pid, image) in [(7, "codex"), (8, "grok"), (9, "editor")] {
            sample.processes.insert(
                pid,
                ProcessSample {
                    start: 50,
                    entry: recognize(image, &[]),
                    cpu: Some(CpuTicks {
                        user: second * 50,
                        system: 0,
                    }),
                    resident_bytes: Some(64 << 20),
                    open_resources: (pid == 7).then_some(12),
                    sockets: (pid == 7).then(Vec::new),
                    ..Default::default()
                },
            );
        }
        s.agents = Some(reducer.reduce(sample));
    }
    s
}

/// The recorded process snapshot of tests/fixtures/top: the desktop app
/// with its helpers, two Claude CLIs, Codex through its node wrapper,
/// an untasked Grok, aider under Python, and two non-agent processes.
pub(in crate::live) fn agents_fixture() -> Snapshot {
    type Row = (u32, u32, u64, String, Vec<String>, Option<String>, u64, u64);
    let at = "2026-12-17T11:58:00Z";
    let mut s = fed(
        &[
            (
                200,
                "Claude",
                "claude",
                Some("claude-opus-5-5"),
                Some("medium"),
                Some("T1505"),
                at,
            ),
            (
                301,
                "Codex",
                "codex",
                Some("gpt-6.3-astra"),
                Some("high"),
                Some("T1400"),
                at,
            ),
            (
                500,
                "GLM-OR",
                "aider",
                Some("z-ai/glm"),
                Some("none"),
                Some("T1450"),
                at,
            ),
            (9, "Grok", "grok", None, None, None, "2026-12-17T09:00:00Z"),
            (
                8,
                "Gemini-AG",
                "agy",
                None,
                None,
                None,
                "2026-12-16T12:00:00Z",
            ),
        ],
        &[8, 9],
    );
    s.size = (0, 0);
    let raw: Vec<Row> = serde_json::from_str(include_str!(
        "../../tests/fixtures/top/agents-snapshot.json"
    ))
    .unwrap();
    let mut reducer = crate::Reducer::default();
    for second in 1..=2u64 {
        let mut sample = crate::Snapshot {
            monotonic: std::time::Duration::from_secs(second),
            process_ticks_per_second: 100,
            ..Default::default()
        };
        sample.host.logical_cpus = 4;
        for (pid, parent, start, image, argv, cwd, mib, threads) in &raw {
            let args: Vec<_> = argv.iter().map(String::as_str).collect();
            sample.processes.insert(
                *pid,
                crate::ProcessSample {
                    parent: Some(*parent),
                    start: *start,
                    entry: crate::recognize(image, &args),
                    cpu: Some(crate::CpuTicks {
                        user: second * u64::from(*pid),
                        system: 0,
                    }),
                    resident_bytes: Some(mib << 20),
                    threads: Some(*threads),
                    command: Some(crate::Command {
                        image: image.clone(),
                        argv: argv.clone(),
                        cwd: cwd.clone(),
                        title: None,
                    }),
                    ..Default::default()
                },
            );
        }
        mark_live(&mut sample, &s.live);
        s.agents = Some(reducer.reduce(sample));
    }
    // Claude Code at pid 200 hosts two subagent tasks in-process.
    s.hosted = BTreeMap::from([(200, vec!["T1505a".into(), "T1505b".into()])]);
    s.reported.insert(
        "T1505a".into(),
        Reported {
            project: Some("Aeon".into()),
            stage: Some("TASK_STATE_WORKING".into()),
            ..Default::default()
        },
    );
    s
}

/// The rows under each provider, spacing squeezed.
fn under(frame: &str, name: &str) -> Vec<String> {
    let mut lines = frame.lines().skip_while(|l| !l.starts_with(name));
    lines.next().unwrap_or_else(|| panic!("no {name}: {frame}"));
    lines
        .take_while(|l| l.starts_with(' '))
        .map(squeezed)
        .collect()
}

#[test]
fn every_running_process_is_one_job_under_its_model() {
    let s = agents_fixture();
    let frame = render(&s).0;
    assert_eq!(
        under(&frame, "Claude (Anthropic)"),
        [
            "Claude app 75.8% 540MiB - - 3",
            r#"- "planning" Claude·model not reported"#,
            "Claude·claude-opus-5-5·medium 100.2% 408MiB - - 2",
            "T1505 2m00s",
            "T1505a agent working",
            "T1505b agent",
        ],
        "{frame}"
    );
    // One model row for node and the CLI it runs.
    assert_eq!(
        under(&frame, "Codex (OpenAI)"),
        [
            "Codex·gpt-6.3-astra·high 150.2% 180MiB - - 2",
            "T1400 2m00s"
        ],
        "{frame}"
    );
    assert_eq!(
        under(&frame, "Grok"),
        [r#"- "scratch" Grok·model not reported"#],
        "{frame}"
    );
    assert_eq!(
        under(&frame, "OpenRouter"),
        ["GLM-OR·glm·none 125.0% 210MiB - - 1", "T1450 2m00s"],
        "{frame}"
    );
    // Nothing of it runs: the provider stays, with its last-seen time.
    assert_eq!(under(&frame, "Gemini-AG"), ["last seen 24h00m ago"]);
    for absent in ["pid ", "notepad", "bash", "RUNS", "Installed", "thr "] {
        assert!(!frame.contains(absent), "{absent}: {frame}");
    }
    for task in ["T1505 ", "T1505a", "T1505b", "T1400", "T1450"] {
        assert_eq!(frame.matches(task).count(), 1, "{task}: {frame}");
    }
}

#[test]
fn a_provider_and_a_model_total_their_processes() {
    let s = agents_fixture();
    let frame = s.agents.as_ref().unwrap();
    let text = render(&s).0;
    let model = "Codex·gpt-6.3-astra·high";
    for (pick, row, processes, mib) in [
        (
            provider("Claude (Anthropic)"),
            "Claude (",
            6,
            300 + 150 + 90 + 400 + 8 + 380,
        ),
        (
            jobs::Pick::Model("Codex (OpenAI)".into(), model.into(), true),
            "  Codex·",
            2,
            60 + 120,
        ),
    ] {
        let trees = jobs::Now::of(&s).trees(&s, &pick);
        let members: Vec<_> = trees
            .iter()
            .flat_map(|id| &frame.trees[id].1.processes)
            .collect();
        let rss: u64 = members.iter().map(|m| m.resident_bytes.unwrap()).sum();
        assert_eq!((members.len(), rss >> 20), (processes, mib));
        let line = text.lines().find(|l| l.starts_with(row)).unwrap();
        assert!(line.contains(&format!(" {mib}MiB ")), "{line}");
        assert!(line.ends_with(&format!(" {processes}")), "{line}");
    }
}

#[test]
fn details_show_the_pids_and_each_process() {
    let mut s = agents_fixture();
    let mut detail = |pick: jobs::Pick| {
        assert!(s.picks().contains(&pick), "{pick:?}");
        s.view.selected = Some(pick);
        s.view.detail = Some(vec![]);
        s.load_detail(Path::new("tests/fixtures/top"));
        render(&s).0
    };
    let has = |detail: &str, parts: &[&str]| {
        for part in parts {
            assert!(detail.contains(part), "{part}: {detail}");
        }
    };
    // The rows of the table, spacing squeezed: process, what it is, CPU,
    // memory, threads, age, PID, then the task and the folder.
    let rows = |detail: &str| -> Vec<String> {
        let table = detail.lines().skip_while(|l| !l.starts_with("PROCESS"));
        let table = table.take_while(|l| !l.starts_with("Net "));
        table.map(squeezed).collect()
    };
    let head = "PROCESS WHAT IT IS CPU RSS THREADS AGE PID TASK, FOLDER";
    let claude = "Claude (Anthropic)";
    let app = detail(jobs::Pick::App(claude.into()));
    assert_eq!(
        rows(&app),
        [
            head,
            "3 processes 75.8% 540MiB 72",
            "claude helper gpu-process 25.5% 90MiB 12 - 102 -",
            "claude helper renderer 25.2% 150MiB 20 - 101 -",
            "claude app 25.0% 300MiB 40 - 100 u",
        ],
        "{app}"
    );
    let own = detail(job(claude, "200"));
    has(&own, &["ClaudeCode #200", "Kind T1505 (its task ID)"]);
    assert_eq!(
        rows(&own)[..3],
        [
            head,
            "2 processes 100.2% 408MiB 19",
            "claude subagent host 50.0% 400MiB 18 2m00s 200 T1505 wt-claude-T1505",
        ],
        "{own}"
    );
    assert!(!own.contains(" 210 ") && !own.contains(" 100 "), "{own}");
    let inside = detail(job(claude, "200/T1505a"));
    has(&inside, &["Started as agent (its events name process 200)"]);
    has(&inside, &["Session #200"]);
    let astra = "Codex·gpt-6.3-astra·high";
    let model = detail(jobs::Pick::Model(
        "Codex (OpenAI)".into(),
        astra.into(),
        true,
    ));
    has(&model, &["Codex·gpt-6.3-astra·high"]);
    // Behind the memory stand the threads, the age and the number.
    let pids = |detail: &str| -> Vec<String> {
        let rows = rows(detail).into_iter().skip(2);
        let pid = rows.map(|row| {
            let mut cells = row.split(' ').skip_while(|cell| !cell.ends_with("MiB"));
            cells.nth(3).unwrap().to_owned()
        });
        pid.collect()
    };
    let both = rows(&model);
    assert!(both[2].starts_with("codex cli ") && both[3].starts_with("node wrapper "));
    assert_eq!(pids(&model), ["301", "300"], "{model}");
    let all = detail(provider(claude));
    has(&all, &["Balance unknown  Pace unknown"]);
    assert_eq!(pids(&all), ["210", "200", "102", "101", "100"], "{all}");
}

#[test]
fn hosted_tasks_are_read_from_lmpid() {
    let events = [
        serde_json::json!({"type": crate::protocol::a2a::STATUS_TYPE, "lmtask": "S1",
            "lmpid": "200", "data": {"status": {"state": "TASK_STATE_WORKING"}}}),
        serde_json::json!({"type": crate::protocol::a2a::STATUS_TYPE, "lmtask": "S2",
            "lmpid": 200, "data": {}}),
        serde_json::json!({"type": crate::protocol::a2a::STATUS_TYPE, "lmtask": "S3",
            "lmpid": "x", "data": {}}),
    ];
    let hosted = feed::Events::from_events(&events).hosted();
    assert_eq!(
        hosted,
        BTreeMap::from([(200, vec!["S1".to_string(), "S2".into()])])
    );
}

pub(in crate::live) fn send(s: &mut Snapshot, bytes: &[u8]) -> bool {
    let mut decoder = keys::Decoder::default();
    let bytes = bytes.iter().copied().map(Some).chain([None]);
    let keys: Vec<_> = bytes.filter_map(|b| decoder.feed(b)).collect();
    keys.into_iter().any(|key| {
        let end = s.handle(key, Path::new("tests/fixtures/top"));
        errands(s);
        end
    })
}

/// Do what the keys asked for.
pub(in crate::live) fn errands(s: &mut Snapshot) {
    for errand in s.errands() {
        s.done(errand.run(), Instant::now());
    }
}

/// The pid of the selected job.
pub(in crate::live) fn pid(s: &Snapshot) -> Option<u32> {
    match s.view.selected.as_ref()? {
        jobs::Pick::Job(_, id) => id.parse().ok(),
        _ => None,
    }
}

#[test]
fn arrows_detail_and_exit() {
    let mut s = process_fixture();
    s.reconcile();
    s.size = (120, 60);
    assert!(table(&s).contains("> Codex (OpenAI)"));
    // Codex, its job, Grok, its job.
    assert!(!send(&mut s, b"\x1b[B\x1b[Bj\r"));
    let detail = render(&s).0;
    for part in [
        "Grok #8",
        "Balance unknown  Pace unknown",
        "fixture",
        "timed_out",
        "file write?",
        "Actions tail",
    ] {
        assert!(detail.contains(part), "{part}: {detail}");
    }
    assert!(!detail.contains("proc_start") && !detail.contains("unrelated"));
    assert!(!send(&mut s, b"\x1bOA\x1bOA"));
    let frame = render(&s).0;
    assert!(
        frame.contains("Codex #7") && frame.contains("7 Ta active") && !frame.contains("fixture"),
        "{frame}"
    );
    assert!(!send(&mut s, b"\njj"));
    assert!(table(&s).contains("> Tb"));
    for bytes in [b"kk".as_slice(), b"\x1b[A\x1b[A"] {
        assert!(!send(&mut s, bytes));
        assert_eq!(pid(&s), Some(7));
        assert!(!send(&mut s, b"\x1bOBj"));
        assert_eq!(pid(&s), Some(8));
    }
    for key in [b'q', 3] {
        assert!(send(&mut s, &[key]));
    }
}

#[test]
fn filter_edit_and_refresh() {
    let mut s = process_fixture();
    s.reconcile();
    assert!(!send(&mut s, b"/qjs"));
    assert!(render(&s).0.contains("No matching agents"));
    assert!(!send(&mut s, b"\x1b"));
    assert!(!s.view.editing);
    assert!(!send(&mut s, b"/Grx\x7fo\r"));
    let frame = table(&s);
    assert!(frame.contains("> Grok") && !frame.contains("Codex"));
    // The selected job ends: its provider is selected, no detail open.
    assert!(!send(&mut s, b"/\rj\r"));
    assert_eq!(pid(&s), Some(8));
    assert!(s.view.detail.is_some());
    s.live.retain(|r| r.pid != 8);
    s.agents.as_mut().unwrap().trees.retain(|id, _| id.pid != 8);
    s.reconcile();
    assert!(s.view.detail.is_none());
    assert_eq!(s.view.selected, Some(provider("Grok (xAI)")));
    assert!(!render(&s).0.contains("Tb"));
}

#[test]
fn sorting_and_small_viewport() {
    let mut s = process_fixture();
    let last = |s: &mut Snapshot, change: &dyn Fn(&mut crate::Tree)| {
        let trees = &mut s.agents.as_mut().unwrap().trees;
        change(&mut trees.values_mut().last().unwrap().1);
    };
    last(&mut s, &|t| t.resident_bytes.value = Some(128 << 20));
    s.reconcile();
    s.view.sort = keys::Sort::Cpu;
    let first = |s: &Snapshot| s.picks()[0].provider().to_owned();
    assert_eq!(first(&s), "Codex (OpenAI)");
    assert!(!send(&mut s, b"s"));
    assert_eq!(first(&s), "Grok (xAI)");
    assert_eq!(s.view.selected, Some(provider("Codex (OpenAI)")));
    s.size = (40, 2);
    assert!(table(&s).contains("> Codex"));
    // On through the others, and by CPU again.
    let others = keys::Sort::ALL.len() - 1;
    assert!(!send(&mut s, "s".repeat(others).as_bytes()));
    assert_eq!(first(&s), "Codex (OpenAI)");
    last(&mut s, &|t| t.host_share = Some(0.9));
    assert_eq!(first(&s), "Grok (xAI)");
}

#[test]
fn live_layout_resize_keeps_scroll_and_selection() {
    let mut s = process_fixture();
    let trees = &mut s.agents.as_mut().unwrap().trees;
    let (&id, &(agent, _)) = trees.last_key_value().unwrap();
    for pid in 10..60 {
        trees.insert(crate::Lifetime { pid, ..id }, (agent, Default::default()));
    }
    s.reconcile();
    assert!(!send(&mut s, b"jjJJ"));
    let selected = s.view.selected.clone();
    assert_eq!(selected, Some(provider("Grok (xAI)")));
    let sizes = [
        (120, 40),
        (80, 24),
        (40, 12),
        (40, 40),
        (120, 12),
        (59, 24),
        (99, 24),
        (100, 23),
        (100, 24),
    ];
    for size in sizes {
        assert!(s.resize(size));
        let (_, offset) = render(&s);
        let frame = shown(&s).join("\n");
        s.offset = offset;
        assert_eq!(s.view.selected, selected);
        assert!(table(&s).contains("> Grok (xAI)"), "{size:?}: {frame}");
        let wide = |line: &str| line.chars().count() >= usize::from(size.0);
        assert!(
            !frame.replace(['[', ']'], "").lines().any(wide),
            "{size:?}: {frame}"
        );
        assert!(frame.split('\n').count() == usize::from(size.1));
    }
    // The last of its 51 jobs stays on screen at every size.
    assert!(!send(&mut s, b"\x1b[F"));
    while pid(&s).is_none() {
        assert!(!send(&mut s, b"k"));
    }
    for size in [(40, 12), (80, 24), (120, 40)] {
        assert!(s.resize(size));
        let (frame, offset) = render(&s);
        assert!(table(&s).contains("> -"), "{size:?}: {frame}");
        s.offset = offset;
    }
}

#[test]
fn no_line_is_wider_than_the_screen() {
    let mut s = agents_fixture();
    for pid in [200, 301, 500] {
        s.reported.entry(format!("T{pid}")).or_default();
    }
    let folder = std::path::PathBuf::from("C:\\src\\wt-claude-T1505-a-rather-long-folder-name");
    s.live[0].cwd = Some(folder.display().to_string());
    let change = runs::Change {
        added: 1234,
        removed: 567,
        jobs: 3,
    };
    s.run_lines.insert(folder, Some(change));
    for width in [40, 60, 80, 150] {
        s.size = (width, 60);
        let frame = shown(&s).join("\n").replace(['[', ']'], "");
        for line in frame.lines() {
            assert!(line.chars().count() < usize::from(width), "{width}: {line}");
        }
        // Nothing is cut off either; a name longer than the line breaks.
        let text = squeezed(&frame);
        if width == 40 {
            continue;
        }
        for part in ["lines +1234/-567", "shared by 3 jobs", "long-folder-name"] {
            assert!(text.contains(part), "{width} {part}: {frame}");
        }
    }
}

/// A shorter screen gives up second lines, from the bottom, and only as
/// many as it must; the jobs all stay while their own lines fit.
#[test]
fn second_lines_use_every_row_that_is_free() {
    let mut s = agents_fixture();
    for row in &mut s.live {
        row.cwd = Some(format!("/w/folder-{}", row.pid));
    }
    s.size = (100, 60);
    let rows = jobs::rows(&s);
    let first: usize = rows.iter().map(|r| r.lines.len()).sum();
    let more: usize = rows.iter().map(|r| r.more.len()).sum();
    assert!(more >= 4, "{more}");
    // The header, the table's head and the bar take one row each.
    for free in 0..=more + 2 {
        s.size.1 = (3 + first + free) as u16;
        let shown = shown(&s);
        let blank = shown.iter().filter(|l| l.is_empty()).count();
        assert_eq!(blank, free.saturating_sub(more), "{free}: {shown:#?}");
        for line in rows.iter().flat_map(|r| &r.lines) {
            assert!(shown.contains(line), "{free} {line}");
        }
        let kept = rows.iter().flat_map(|r| &r.more).take(free);
        for line in kept {
            assert!(shown.contains(line), "{free} {line}");
        }
    }
    // Not even the jobs fit: no second line takes a row from them.
    s.size.1 = (2 + first) as u16;
    assert!(
        !shown(&s)
            .iter()
            .any(|l| rows.iter().any(|r| r.more.contains(l)))
    );
}

#[test]
fn a_failed_probe_leaves_the_balance_column_narrow() {
    let mut s = agents_fixture();
    s.size = (130, 40);
    let before = shown(&s);
    let mut usage = crate::agents::usage::Usage::default();
    usage.unavailable_since = Some("2026-12-17T11:00:00+00:00".into());
    usage.last_good = Some("100% used, 2d ago at 2026-12-15T02:33:51+00:00".into());
    s.readings = [("Grok".to_owned(), usage)].into();
    let after = shown(&s);
    let at = after.iter().position(|l| l.contains("Grok (xAI)")).unwrap();
    assert_eq!(after[..=at], before[..=at]);
    assert_eq!(after[at + 1], "       last good: 100% used, 2d ago");
    s.view.selected = Some(provider("Grok (xAI)"));
    s.view.detail = Some(vec![]);
    s.load_detail(Path::new("tests/fixtures/top"));
    let detail = render(&s).0;
    assert!(detail.contains("Balance unknown  Pace"), "{detail}");
    assert!(detail.contains("last good: 100% used, 2d ago"), "{detail}");
}

#[test]
fn the_details_of_a_job_have_its_providers_reading_and_pace() {
    let mut s = process_fixture();
    let mut usage = crate::agents::usage::Usage::default();
    (usage.balance_pct, usage.pace) = (Some(60.), "behind");
    usage.read_at = Some(s.now - chrono::Duration::minutes(40));
    s.readings = [("Codex".to_owned(), usage)].into();
    s.reconcile();
    assert!(!send(&mut s, b"j\r"));
    let known = "Balance 60%  Pace behind  read 40m ago";
    for size in [(0, 0), (120, 40), (79, 23), (60, 16), (60, 4)] {
        s.size = size;
        let codex = render(&s).0;
        assert_eq!(codex.matches(known).count(), 1, "{size:?} {codex}");
        assert!(!send(&mut s, b"jj"));
        let grok = render(&s).0;
        assert!(grok.contains("Balance unknown  Pace unknown"), "{grok}");
        assert!(!send(&mut s, b"kk"));
    }
    // A narrow window breaks the line and loses nothing.
    s.size = (24, 20);
    let narrow = shown(&s).join(" ");
    assert!(squeezed(&narrow).contains(&squeezed(known)), "{narrow}");
}

#[test]
fn event_status_takes_the_sample_status_position() {
    let mut s = empty_snapshot();
    let plain = render(&s).0;
    s.events = Some("Events off (needs admin): scanning every 2s".into());
    let frame = render(&s).0;
    let lines: Vec<_> = frame.split("\r\n").collect();
    assert_eq!(lines[1], "Events off (needs admin): scanning every 2s");
    assert_eq!(lines[0], plain.split("\r\n").next().unwrap());
}

#[test]
fn idle_clients_keep_their_row_without_a_process_sample() {
    let mut s = fed(
        &[(
            1,
            "GLM-OR",
            "aider",
            Some("z-ai/glm"),
            Some("none"),
            None,
            "2026-12-17T11:00:00Z",
        )],
        &[1],
    );
    s.agents = None;
    let frame = render(&s).0;
    assert!(frame.contains("Process sample unavailable"));
    assert_eq!(frame.matches("OpenRouter").count(), 1);
}

#[test]
fn one_table_aligns_models_and_sums_only_linked_processes() {
    let at = "2026-12-17T11:59:00Z";
    let opus = Some("claude-opus-5-5");
    // Pid 19 runs T3; tree 9 has no live row, so it stays unlinked.
    let mut s = fed(
        &[
            (
                7,
                "Claude",
                "claude",
                opus,
                Some("medium"),
                Some("T1178"),
                at,
            ),
            (8, "Claude", "claude", opus, Some("medium"), Some("T2"), at),
            (19, "Claude", "claude", opus, Some("low"), Some("T3"), at),
            (4, "New-OR", "aider", None, None, Some("T4"), at),
        ],
        &[],
    );
    let mut sample = crate::Snapshot::default();
    for (pid, mib, files) in [(7, 50, 19), (8, 100, 1000), (9, 32, 17)] {
        sample.processes.insert(
            pid,
            crate::ProcessSample {
                start: 50,
                entry: crate::recognize("claude", &[]),
                resident_bytes: Some(mib << 20),
                open_resources: Some(files),
                ..Default::default()
            },
        );
    }
    let mut frame = crate::Reducer::default().reduce(sample);
    for (_, tree) in frame.trees.values_mut() {
        tree.host_share = Some(0.0005);
        tree.cpu_ticks = crate::Metric {
            value: Some(1),
            known: 1,
        };
    }
    s.agents = Some(frame);
    for size in [(0, 0), (60, 16), (79, 23), (80, 24), (100, 24), (120, 40)] {
        s.size = size;
        let frame = table(&s);
        let lines: Vec<_> = frame.lines().collect();
        let on_screen = shown(&s);
        let fields = |i: usize| lines[i].split_whitespace().collect::<Vec<_>>().join(" ");
        // Load and process count need a screen of 80 columns.
        let full = size.0 == 0 || size.0 >= 80;
        let more = |text: &str, rest: &str| match full {
            true => format!("{text} {rest}"),
            false => text.to_owned(),
        };
        assert_eq!(
            fields(1),
            more("AGENT PROVIDER BALANCE PACE CPU RSS FILES", "LOAD PROCS"),
            "{frame}"
        );
        assert_eq!(
            fields(2),
            more("Claude (Anthropic) unknown unknown 0.1% 182MiB 1036", "- 3"),
            "{frame}"
        );
        // Tree 9 has no live row: a job of the provider's all the same.
        assert_eq!(lines[3], "  -  Claude·model not reported");
        assert_eq!(lines[4], "  Claude·claude-opus-5-5·low");
        assert!(lines[5].starts_with("    T3  "));
        assert_eq!(
            fields(6),
            more("Claude·claude-opus-5-5·medium 0.1% 150MiB 1019", "- 2")
        );
        assert!(lines[6].starts_with("  Claude"));
        assert!(lines[7].starts_with("    T2  "));
        assert!(lines[8].starts_with("    T1178  "));
        assert_eq!(under(&frame, "OpenRouter").len(), 1, "{frame}");
        assert!(!frame.contains("·?"));
        for (i, value, column) in [
            (2, "unknown", "BALANCE"),
            (6, "0.1%", "CPU"),
            (6, "150MiB", "RSS"),
            (6, "1019", "FILES"),
            (2, "182MiB", "RSS"),
        ] {
            let end = |line: &str, text: &str| {
                line.split_once(text).unwrap().0.chars().count() + text.len()
            };
            let (row, head) = (&on_screen[i], &on_screen[1]);
            assert_eq!(end(row, value), end(head, column), "{frame}");
        }
        for forbidden in [
            "-- Claude",
            " #7",
            "Handles",
            "FDs",
            "Net ",
            "Context ",
            "Quota ",
        ] {
            assert!(!frame.contains(forbidden), "{frame}");
        }
        assert!(under(&frame, "OpenRouter")[0].starts_with("T4 New-OR"));
    }
}

#[test]
fn resize_reflows_scrolled_frame_and_preserves_input() {
    let mut s = process_fixture();
    s.reconcile();
    assert!(!send(&mut s, b"\x1b[B\x1b[BJJJJJJ"));
    assert!(!s.resize((80, 24)));
    assert!(!s.resize((0, 10)));
    assert_eq!(s.offset, 6);
    assert!(s.resize((79, 24)));
    assert!(table(&s).contains("> Grok (xAI)"));
    assert!(s.resize((32, 1)));
    let row = table(&s);
    assert!(
        row.starts_with("> Grok (xAI)") && !row.contains('\n'),
        "{row}"
    );
    assert!(s.resize((1, 1)));
    assert_eq!(render(&s).0, "");
    assert!(!send(&mut s, b"/co"));
    assert!(s.resize((u16::MAX, 24)));
    let frame = table(&s);
    assert!(frame.starts_with("Search /co_") && frame.contains("> Codex (OpenAI)"));
    assert!(!frame.contains("Grok"));
}

#[test]
fn a_short_screen_follows_the_selection() {
    let mut s = process_fixture();
    s.reconcile();
    for (width, height) in [(60, 2), (60, 1), (100, 3)] {
        s.size = (width, height);
        for (i, pick) in s.picks().into_iter().enumerate() {
            assert!(!send(&mut s, if i == 0 { b"g" } else { b"j" }));
            assert_eq!(s.view.selected.as_ref(), Some(&pick));
            let (frame, offset) = render(&s);
            s.offset = offset;
            assert!(
                table(&s).contains("> ") && frame.lines().count() <= usize::from(height),
                "{height} {pick:?}: {frame}"
            );
        }
    }
}

#[test]
fn tiny_frame_scrolls_to_compact_metrics() {
    let mut s = process_fixture();
    s.size = (16, 3);
    let mut seen = String::new();
    for offset in 0..100 {
        s.offset = offset;
        let (frame, actual) = render(&s);
        assert!(frame.lines().count() <= 3 && frame.lines().all(|l| l.chars().count() < 16));
        seen.push_str(&frame);
        if actual < offset {
            break;
        }
    }
    assert!(seen.contains("25.0%") && seen.contains("64MiB") && seen.contains("Grok"));
}

#[test]
fn every_provider_shows_and_only_running_models_do() {
    let s = fed(&[], &[]);
    let (frame, _) = render(&s);
    for provider in [
        "Claude (Anthropic)",
        "Codex (OpenAI)",
        "Gemini-AG (Google)",
        "Grok (xAI)",
        "OpenRouter",
    ] {
        assert!(frame.contains(provider), "{provider}: {frame}");
    }
    assert!(!frame.contains("last seen") && !frame.contains("Other"));
    let at = "2026-12-17T11:00:00Z";
    let (fast, slow) = (Some("medium"), Some("xhigh"));
    let model = Some("grok-4.6");
    let seen = [
        (1, "Grok", "grok", model, fast, Some("T1"), at),
        (2, "Grok", "grok", model, slow, Some("T2"), at),
    ];
    let frame = render(&fed(&seen, &[])).0;
    assert!(frame.contains("Grok·grok-4.6·medium"), "{frame}");
    assert!(frame.contains("Grok·grok-4.6·xhigh"), "{frame}");
    // One run ends: its model's row goes, the other stays.
    let frame = render(&fed(&seen, &[1])).0;
    assert!(
        !frame.contains("medium") && !frame.contains("T1"),
        "{frame}"
    );
    assert!(frame.contains("Grok·grok-4.6·xhigh"), "{frame}");
    assert!(!frame.contains("last seen"), "{frame}");
    // Both ended: the provider alone, and what the store kept is there.
    let s = fed(&seen, &[1, 2]);
    let frame = render(&s).0;
    assert!(!frame.contains("grok-4.6"), "{frame}");
    assert!(frame.contains("  last seen 1h00m ago"), "{frame}");
}

#[test]
fn with_the_rights_the_view_reads_no_account_and_says_once_what_it_leaves() {
    // Replayed or not: no tool is asked for an account's figures.
    assert!(reads_accounts(false, false));
    assert!(!reads_accounts(false, true));
    assert!(!reads_accounts(true, false));
    assert_eq!(alone(false), None);
    let said = alone(true).unwrap();
    assert!(said.contains("starts no tool"), "{said}");
    assert!(said.contains("answers no other program"), "{said}");
    // No dispatch request is answered and no tool is asked for its version.
    assert!(look::serves(true, false) && look::scans(true, false));
    assert!(!look::serves(true, true) && !look::scans(true, true));
    assert!(!look::serves(false, false) && !look::scans(false, false));
}
