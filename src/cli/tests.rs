// SPDX-License-Identifier: BSD-3-Clause
use super::*;

/// The words with the name of the program before them, as they are typed.
fn parse(words: impl IntoIterator<Item = OsString>) -> Result<Mode, CliError> {
    super::parse(&words.into_iter().skip(1).collect::<Vec<_>>())
}

fn args(parts: &[&str]) -> Vec<OsString> {
    parts.iter().map(OsString::from).collect()
}

#[test]
fn version_takes_no_arguments() {
    assert!(matches!(
        parse(args(&["aeon", "--version"])),
        Ok(Mode::Say(text)) if text == version() + "\n"
    ));
    assert!(parse(args(&["aeon", "--version", "extra"])).is_err());
    assert!(USAGE.contains("aeon --version"));
}

#[test]
fn installed_takes_only_json() {
    for (words, json) in [
        (["aeon", "--installed"].as_slice(), false),
        (&["aeon", "--installed", "--json"], true),
    ] {
        assert!(matches!(parse(args(words)), Ok(Mode::Installed(j)) if j == json));
    }
    assert!(parse(args(&["aeon", "--installed", "extra"])).is_err());
    assert!(parse(args(&["aeon", "--installed", "--json", "x"])).is_err());
    assert!(USAGE.contains("aeon --installed [--json]"));
}

#[test]
fn doctor_takes_only_json() {
    for (words, json) in [
        (["aeon", "doctor"].as_slice(), false),
        (&["aeon", "doctor", "--json"], true),
    ] {
        assert!(matches!(parse(args(words)), Ok(Mode::Doctor(j)) if j == json));
    }
    assert!(parse(args(&["aeon", "doctor", "chip"])).is_err());
    assert!(parse(args(&["aeon", "doctor", "--json", "x"])).is_err());
}

#[test]
fn machine_commands_parse() {
    let of = |line: &str| {
        let words = std::iter::once("aeon").chain(line.split_whitespace());
        match parse(words.map(OsString::from)) {
            Ok(Mode::Machine(machine)) => Some(format!("{machine:?}")),
            _ => None,
        }
    };
    for (line, is) in [
        ("machine", "Show(false)"),
        ("machine --json", "Show(true)"),
        ("machine on", "Turn(true)"),
        ("machine off", "Turn(false)"),
        ("machine record", "Record(None, false)"),
        (
            "machine record --minutes 20 --json",
            "Record(Some(20), true)",
        ),
    ] {
        assert_eq!(of(line).as_deref(), Some(is), "{line}");
    }
    for line in [
        "machine off --json",
        "machine --json --json",
        "machine record --minutes",
        "machine record --minutes 0",
        "machine record --minutes x",
        "machine now",
    ] {
        assert_eq!(of(line), None, "{line}");
    }
}

#[test]
fn release_commands_parse() {
    let mut lines = include_str!("../../docs/manual/commands.md").lines();
    assert!(lines.any(|line| line == "## Release"));
    let mut missing: std::collections::BTreeSet<_> =
        completions::commands().iter().map(|c| c.name).collect();
    let known = missing.clone();
    let mut listed = std::collections::BTreeSet::new();
    for line in lines.take_while(|line| !line.starts_with("## ")) {
        let Some(entry) = line.strip_prefix("- ") else {
            continue;
        };
        let (command, description) = entry.strip_prefix('`').unwrap().split_once("` ").unwrap();
        assert!(!description.is_empty());
        let mut words = command.split_whitespace();
        assert_eq!(words.next(), Some("aeon"));
        let name = words.next().unwrap();
        assert!(known.contains(name), "unknown command: {name}");
        assert!(listed.insert(command), "duplicate command: {command}");
        missing.remove(name);
        let words = command.split_whitespace().map(OsString::from);
        if command.starts_with("aeon report agent ") {
            // The parser looks the agent up in the records: an empty root
            // proves the words are right on every machine.
            let words = words.chain(["--root".into(), "no-such-root".into()]);
            assert!(
                matches!(parse(words), Err(CliError::Usage(e)) if e.starts_with("no agent NAME in ")),
                "{command}"
            );
            continue;
        }
        parse(words).unwrap_or_else(|err| panic!("{command}: {err:?}"));
    }
    assert!(missing.is_empty(), "missing release commands: {missing:?}");
}

/// The `record` subcommands and flags that run are exactly those of the help.
#[test]
fn record_table_matches_the_implementation() {
    let sorted = |words: Vec<&'static str>| {
        let mut words = words;
        words.sort_unstable();
        words
    };
    let mut implemented: Vec<_> = aeon::store::record::KINDS
        .iter()
        .map(|k| (k.name, sorted([k.flags, &["--root"]].concat())))
        .collect();
    implemented.sort();
    let mut table: Vec<_> = completions::commands()
        .iter()
        .filter(|c| c.name == "record")
        .map(|c| (c.action, sorted(c.flags().collect())))
        .collect();
    table.sort();
    assert_eq!(table, implemented);
}

#[test]
fn record_instance_runs_from_the_command_line() {
    let root = aeon::scratch::test_dir("T1605-instance");
    let mut words = args(&[
        "aeon",
        "record",
        "instance",
        "--agent",
        "GLM-OR",
        "--client",
        "aider",
        "--host",
        "openrouter",
        "--model",
        "z-ai/glm",
        "--effort",
        "high",
        "--first-seen",
        "2026-12-01T00:00:00Z",
        "--last-seen",
        "2026-12-02T00:00:00Z",
        "--runs",
        "3",
        "--root",
    ]);
    words.push(root.clone().into());
    assert_eq!(parse(words).unwrap().carry_out().unwrap().2, 0);
    let store = aeon::instances::Store::open(&root).unwrap();
    let agents = store.agents().unwrap();
    assert_eq!(agents.len(), 1);
    let a = &agents[0];
    assert_eq!(
        [&a.name, &a.client, &a.host, &a.first_seen, &a.last_seen],
        [
            "GLM-OR",
            "aider",
            "openrouter",
            "2026-12-01T00:00:00Z",
            "2026-12-02T00:00:00Z"
        ]
    );
    assert_eq!(
        store.pairs("GLM-OR").unwrap(),
        [("z-ai/glm".into(), "high".into(), 3)]
    );
    assert!(store.live().unwrap().is_empty());
    drop(store);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn completions_only_accepts_zsh() {
    assert!(matches!(
        parse(args(&["aeon", "completions", "zsh"])),
        Ok(Mode::Say(script)) if script.starts_with("#compdef aeon")
    ));
    for tail in ["", "bash", "zsh extra"] {
        let words = format!("aeon completions {tail}");
        assert!(parse(words.split_whitespace().map(OsString::from)).is_err());
    }
    assert!(USAGE.contains("aeon completions zsh"));
}

#[test]
fn deep_requires_one_known_action() {
    use aeon::run::deep::Command::*;
    for (action, expected) in [("start", Start), ("status", Status), ("stop", Stop)] {
        assert!(matches!(parse(args(&["aeon","deep",action])),Ok(Mode::Deep(c)) if c == expected));
    }
    assert!(parse(args(&["aeon", "deep"])).is_err());
    assert!(parse(args(&["aeon", "deep", "restart"])).is_err());
    assert!(parse(args(&["aeon", "deep", "start", "extra"])).is_err());
}

#[test]
fn version_comes_from_the_manifest() {
    let manifest = include_str!("../../Cargo.toml")
        .lines()
        .find_map(|l| l.strip_prefix("version = \""))
        .and_then(|l| l.strip_suffix('"'))
        .unwrap();
    let shown = match manifest.split_once("-a.") {
        Some((numbers, revision)) => format!("{numbers}.{revision}a"),
        None => manifest.replacen('-', "", 1),
    };
    assert_eq!(version(), format!("aeon {shown}"));
    // The help lists the switch that prints it.
    assert!(USAGE.lines().any(|line| line == "aeon --version"));
}

#[test]
fn help_names_the_monitor_and_binary() {
    assert_eq!(env!("CARGO_PKG_NAME"), "aeon");
    assert!(USAGE.starts_with("Aeon\n\naeon [top]"));
    assert!(USAGE.lines().skip(2).all(|line| line.starts_with("aeon ")));
}

/// What the help says of the two folders is what they do.
#[test]
fn help_names_the_folders() {
    let settings = include_str!("../../docs/manual/settings.md");
    for name in ["AEON_HISTORY_DIR", "AEON_HOME"] {
        assert!(NOTES.contains(name), "{name}");
        assert!(settings.contains(name), "{name}");
    }
    assert!(NOTES.contains("AEON_HOME         the agent registry (agents.json) alone"));
}

#[test]
fn serve_is_the_view_in_front_and_takes_no_words() {
    assert!(matches!(parse(args(&["aeon", "serve"])), Ok(Mode::Serve)));
    for wrong in ["--quit", "more", "--refresh"] {
        let mode = parse(args(&["aeon", "serve", wrong]));
        assert!(matches!(mode, Err(CliError::Usage(_))), "{wrong}");
    }
    assert!(help_for("serve", "").unwrap().starts_with("aeon serve"));
    let follow = help_for("log", "").unwrap();
    assert!(follow.contains("aeon log --follow RUN-ID"), "{follow}");
}

#[test]
fn a_run_in_the_background_is_handed_over_word_by_word() {
    let given = [
        "aeon",
        "run",
        "--background",
        "--task",
        "T1::Sample",
        "--agent",
        "Codex",
        "--run-id",
        "r-1",
        "--log",
        "logs",
        "--",
        "tool",
        "--background",
    ];
    let Ok(Mode::Background(run)) = parse(args(&given)) else {
        panic!("no run in the background");
    };
    assert_eq!(run.1.run, "r-1");
    assert_eq!(run.1.args, args(&given[2..]));
    assert!(run.1.input.is_none());
    // Behind `--` the word belongs to the program.
    let own = [&given[..2], &given[3..]].concat();
    assert!(matches!(parse(args(&own)), Ok(Mode::Run(_))));
    // The process without a window is known by the word that comes first.
    let word = aeon::run::background::WORD;
    let mut words = args(&["run", word, "--run-id", "r-1", "--background"]);
    assert!(behind(&mut words));
    assert_eq!(words, args(&["run", "--run-id", "r-1", "--background"]));
    for other in [&["run", "--", word][..], &["top", word], &["run"], &[]] {
        let mut words = args(other);
        assert!(!behind(&mut words));
        assert_eq!(words, args(other));
    }
}

#[test]
fn top_args() {
    assert!(matches!(parse(args(&["aeon"])), Ok(Mode::Top(None, None))));
    assert!(matches!(
        parse(args(&["aeon", "top"])),
        Ok(Mode::Top(None, None))
    ));
    let half = parse(args(&["aeon", "top", "--refresh", "500ms"]));
    assert!(matches!(half, Ok(Mode::Top(d, None)) if d == aeon::live::Delay::parse("500ms")));
    let look = parse(args(&["aeon", "top", "--look", "--refresh", "2s"]));
    assert!(matches!(look, Ok(Mode::Top(Some(_), Some(true)))));
    let classic = parse(args(&["aeon", "top", "--classic"]));
    assert!(matches!(classic, Ok(Mode::Top(None, Some(false)))));
    let quit = parse(args(&["aeon", "top", "--quit"]));
    assert!(matches!(quit, Ok(Mode::TopQuit)));
    for wrong in [
        &["extra"][..],
        &["--quit", "--look"],
        &["--quit", "more"],
        &["--refresh", "2s", "--quit"],
        &["more", "--look"],
        &["--refresh", "--look"],
        &["--look", "--look"],
        &["--look", "--classic"],
        &["--refresh"],
        &["--refresh", "99ms"],
        &["--refresh", "11s"],
        &["--refresh", "2s", "more"],
    ] {
        let all = [&["aeon", "top"], wrong].concat();
        assert!(
            matches!(parse(args(&all)), Err(CliError::Usage(_))),
            "{wrong:?}"
        );
    }
}

#[test]
fn export_args() {
    assert!(matches!(
        parse(args(&[
            "aeon",
            "export",
            "--brief",
            "report",
            "--day",
            "2026-12-16"
        ])),
        Ok(Mode::Export(_, _, Some(_)))
    ));
    for bad in ["2026-02-30", "2026-1-1", "no"] {
        assert!(parse(args(&["aeon", "export", "--brief", "report", "--day", bad])).is_err());
    }
    assert!(parse(args(&["aeon", "export"])).is_err());
}

#[test]
fn parses_a_run_and_keeps_the_command_intact() {
    let mode = parse(args(&[
        "aeon",
        "run",
        "--agent",
        "Grok",
        "--task",
        "T259::Zeta",
        "--run-id",
        "abc",
        "--log",
        "logs",
        "--prompt",
        "my brief.md",
        "--accept",
        "cargo test && cargo fmt --check",
        "--timeout",
        "5",
        "--role",
        "review",
        "--size",
        "small",
        "--error-pattern",
        "ZZZ",
        "--",
        "cmd",
        "--flag",
        "x",
    ]))
    .unwrap();
    let Mode::Run(dispatch) = mode else {
        panic!("summary");
    };
    let (task, request) = *dispatch;
    // The old flags become an A2A task.
    assert_eq!(task.id, "T259");
    assert_eq!(task.meta("liminal.agent"), Some("Grok"));
    assert_eq!(task.meta("liminal.role"), Some("review"));
    assert_eq!(task.meta("liminal.run"), Some("abc"));
    assert_eq!(request.agent, "Grok");
    assert_eq!(
        (request.limits.role, request.limits.size),
        ("review", "small")
    );
    assert_eq!(request.task, "T259");
    assert_eq!(request.run_id, "abc");
    assert_eq!(request.prompt, Some(PathBuf::from("my brief.md")));
    assert_eq!(
        request.accept.as_deref(),
        Some("cargo test && cargo fmt --check")
    );
    assert_eq!(request.timeout, Some(Duration::from_secs(5)));
    assert_eq!(request.program, "cmd");
    assert_eq!(
        request.args,
        vec![OsString::from("--flag"), OsString::from("x")]
    );
    assert_eq!(request.error_patterns, vec!["ZZZ".to_string()]);
}

#[test]
fn a_listed_project_is_checked_wherever_a_task_is_given() {
    let state = aeon::scratch::test_dir("listed");
    std::fs::create_dir_all(aeon::store::config_dir(&state)).unwrap();
    let run = "run --agent A --run-id r --log logs/r --task";
    let event = "event change.merged --task";
    let send = "dispatch --agent codex --brief b.md --base main --task";
    let give = |words: &str, task: &str| {
        let words = format!("aeon {words} {task} -- x");
        let mut words: Vec<_> = words.split(' ').map(OsString::from).collect();
        if words[1] != "run" {
            words.truncate(words.len() - 2);
        }
        let project = |task: &str| task.split_once("::").map(|(_, p)| p.to_owned());
        match run::listed(parse(words)?, &state)? {
            Mode::Run(run) => Ok(run.0.meta("liminal.project").map(str::to_owned)),
            Mode::Event(event) => Ok(project(&event.task)),
            Mode::Send(request, _) => Ok(project(&request.task)),
            other => panic!("{other:?}"),
        }
    };
    for words in [run, event, send] {
        assert_eq!(
            give(words, "T1::Shop").unwrap().as_deref(),
            Some("Shop"),
            "{words}"
        );
    }
    std::fs::write(aeon::store::config(&state, "projects"), "Website\n").unwrap();
    for words in [run, event, send] {
        let known = give(words, "T1::website").unwrap();
        assert_eq!(known.as_deref(), Some("Website"), "{words}");
        let unknown = give(words, "T1::Shop");
        assert!(
            matches!(&unknown, Err(CliError::Usage(e)) if e.contains("Website")),
            "{words}: {unknown:?}"
        );
    }
    std::fs::remove_dir_all(state).unwrap();
}

#[test]
fn a_usage_error_shows_the_help_of_its_command_only() {
    let help_for = |command, action| super::help_for(command, action).unwrap_or_default();
    let run = help_for("run", "");
    assert_eq!(
        run.lines().filter(|l| l.starts_with("aeon run ")).count(),
        5
    );
    assert_eq!(run.lines().filter(|l| l.starts_with("aeon ")).count(), 5);
    for shared in ["runs", "watch"] {
        assert!(help_for(shared, "").starts_with("aeon runs|watch"));
    }
    assert!(help_for("top", "").starts_with("aeon [top]"));
    // Only the lines of the action, where the word is one.
    let lines = |command, action| help_for(command, action).lines().count() - 2;
    assert_eq!(lines("identity", "create"), 2);
    assert_eq!(lines("ledger", "anchor"), 5);
    assert_eq!(lines("machine", "off"), 1);
    assert_eq!(lines("run", "T1"), lines("run", ""));
    for none in ["", "nonsense"] {
        assert_eq!(super::help_for(none, ""), None);
    }
}

#[test]
fn a_wrong_log_level_is_a_usage_error_only_where_a_pass_runs() {
    let args = || vec![OsString::from("run"), "--log".into(), "loud".into()];
    for variable in [None, Some(OsString::from("info"))] {
        let wrong = logged(args(), true, variable);
        assert!(matches!(wrong, Err(CliError::Usage(m)) if m.contains("off|error|warn")));
    }
    assert_eq!(logged(args(), false, Some("loud".into())).unwrap(), args());
    let right = vec![OsString::from("run"), "--log".into(), "off".into()];
    assert_eq!(logged(right, true, None).unwrap(), ["run"]);
}

#[test]
fn what_makes_temp_folders_also_sweeps_them() {
    for command in ["top", "serve", "run", "bench", "tune"] {
        assert!(sweeps(Some(&command.into())), "{command}");
    }
    assert!(sweeps(None));
    for command in ["--version", "--help", "stop", "mcp", "running", ""] {
        assert!(!sweeps(Some(&command.into())), "{command}");
    }
}

#[test]
fn run_accepts_an_a2a_task_file() {
    let dir = aeon::scratch::test_dir("task");
    let path = dir.join("task.json");
    std::fs::write(
        &path,
        r#"{"id":"T1347q::Zeta","contextId":"O14","metadata":{"liminal.agent":"Codex","liminal.role":"review","liminal.size":"small","liminal.model":"gpt-6","liminal.effort":"high","liminal.run":"r7","liminal.command":["codex","exec","-"]}}"#,
    )
    .unwrap();
    let file = path.to_str().unwrap();
    let mode = parse(args(&["aeon", "run", "--a2a", file]));
    let wrong = parse(args(&["aeon", "run", "--a2a", file, "--task", "T2::Zeta"]));
    let flag_command = parse(args(&["aeon", "run", "--a2a", file, "--", "x"]));
    std::fs::remove_file(&path).unwrap();
    let Ok(Mode::Run(dispatch)) = mode else {
        panic!("expected a run")
    };
    let (task, req) = *dispatch;
    assert_eq!(task.context_id.as_deref(), Some("O14"));
    assert_eq!((req.task.as_str(), req.run_id.as_str()), ("T1347q", "r7"));
    assert_eq!(req.agent, "Codex");
    assert_eq!((req.limits.role, req.limits.size), ("review", "small"));
    assert_eq!(req.program, "codex");
    assert_eq!(req.args, vec![OsString::from("exec"), OsString::from("-")]);
    assert_eq!(req.log_dir, aeon::settings::here().logs().join("r7"));
    assert!(wrong.is_err());
    let Ok(Mode::Run(dispatch)) = flag_command else {
        panic!("expected a run")
    };
    assert_eq!(dispatch.1.program, "x");
    assert!(dispatch.1.args.is_empty());
}

#[test]
fn run_refuses_a_task_without_its_project() {
    let base = ["aeon", "run", "--agent", "A", "--run-id", "r", "--log", "l"];
    let with = |task: &str| {
        let mut words = base.to_vec();
        words.extend(["--task", task, "--", "x"]);
        parse(args(&words))
    };
    let Err(CliError::Usage(why)) = with("T1") else {
        panic!("a task without a project must be refused")
    };
    assert!(why.contains("ID::PROJECT"), "{why}");
    assert!(with("T1::a/b").is_err());
    assert!(matches!(with("T1::Atlantis"), Ok(Mode::Run(_))));
}

#[test]
fn event_card_protocols_parse() {
    let Ok(Mode::Event(req)) = parse(args(&[
        "aeon",
        "event",
        "change.abandoned",
        "--task",
        "T9",
        "--reason",
        "superseded",
    ])) else {
        panic!("expected an event")
    };
    assert_eq!(
        (req.kind.as_str(), req.task.as_str()),
        ("change.abandoned", "T9")
    );
    assert!(parse(args(&["aeon", "event", "change.abandoned", "--task", "T9"])).is_err());
    // The one call when a task lands (ledger manual).
    let landed = |extra: &[&str]| {
        let mut v = vec!["aeon", "event", "change.merged", "--task", "T9::Zeta"];
        v.extend(["--run-id", "r9"]);
        v.extend_from_slice(extra);
        parse(args(&v))
    };
    let Ok(Mode::Event(req)) = landed(&[
        "--commit",
        "c9",
        "--added",
        "1",
        "--removed",
        "2",
        "--test-lines",
        "3",
        "--code-lines",
        "4",
        "--cost",
        "0.5",
    ]) else {
        panic!("a landing")
    };
    assert_eq!(req.run.as_deref(), Some("r9"));
    assert_eq!(req.cost_usd, Some(0.5));
    assert_eq!(
        req.detail.change,
        Some(serde_json::json!({"commit": "c9", "added": 1, "removed": 2,
            "test_lines": 3, "code_lines": 4}))
    );
    for bad in [["--added", "-1"], ["--cost", "x"], ["--cost", "-1"]] {
        assert!(landed(&bad).is_err(), "{bad:?}");
    }
    assert!(parse(args(&["aeon", "event", "change.deleted", "--task", "T9"])).is_err());
    assert!(
        parse(args(&[
            "aeon",
            "event",
            "testcaserun.finished",
            "--task",
            "T9"
        ]))
        .is_err()
    );
    for document in ["card", "protocols"] {
        let said = parse(args(&["aeon", document]));
        assert!(matches!(said, Ok(Mode::Say(text)) if text.starts_with('{')));
    }
    assert!(parse(args(&["aeon", "card", "x"])).is_err());
    let send = |extra: &[&str]| {
        let mut v = vec!["aeon", "dispatch", "--agent", "codex", "--task", "T1::Zeta"];
        v.extend_from_slice(extra);
        parse(args(&v))
    };
    let Ok(Mode::Send(req, true)) = send(&["--brief", "b/T1.md", "--base", "main", "--dry-run"])
    else {
        panic!("dispatch --dry-run");
    };
    assert_eq!((req.brief.as_str(), req.base.as_str()), ("b/T1.md", "main"));
    assert!(matches!(
        send(&["--brief", "b.md", "--base", "main"]),
        Ok(Mode::Send(_, false))
    ));
    assert!(send(&["--brief", "/b.md", "--base", "main"]).is_err());
    assert!(send(&["--brief", "b.md"]).is_err());
    assert!(
        parse(args(&[
            "aeon", "dispatch", "--agent", "x", "--task", "T1::Z", "--brief", "b", "--base", "m"
        ]))
        .is_err()
    );
}

#[test]
fn summary_rejects_run_artifacts() {
    for flag in ["--prompt", "--accept"] {
        assert!(parse(args(&["aeon", "run", "--summary", "logs", flag, "x"])).is_err());
    }
}

#[test]
fn history_requires_json_and_bounded_days() {
    assert!(matches!(
        parse(args(&["aeon", "history", "--json", "--days", "7"])),
        Ok(Mode::History(_, 7))
    ));
    assert!(parse(args(&["aeon", "history", "--json", "--days", "0"])).is_err());
    assert!(parse(args(&["aeon", "history"])).is_err());
}

#[test]
fn sessions_requires_known_agent_json_and_valid_cutoff() {
    assert!(matches!(
        parse(args(&[
            "aeon",
            "sessions",
            "--agent",
            "claude",
            "--json",
            "--since",
            "2026-01-01T00:00:00Z"
        ])),
        Ok(Mode::Sessions(agent, Some(_))) if agent.name() == "Claude"
    ));
    assert!(matches!(
        parse(args(&[
            "aeon",
            "sessions",
            "--agent",
            "grok",
            "--json",
            "--since",
            "2026-01-01T00:00:00Z"
        ])),
        Ok(Mode::Sessions(agent, Some(_))) if agent.name() == "Grok"
    ));
    assert!(matches!(
        parse(args(&[
            "aeon", "sessions", "--agent", "deepseek", "--json"
        ])),
        Ok(Mode::Sessions(agent, None)) if agent.name() == "DeepSeek-OR"
    ));
    assert!(matches!(
        parse(args(&[
            "aeon",
            "sessions",
            "--agent",
            "gemini-ag",
            "--json",
            "--since",
            "2026-01-01T00:00:00Z"
        ])),
        Ok(Mode::Sessions(agent, Some(_))) if agent.name() == "Gemini-AG"
    ));
    assert!(matches!(
        parse(args(&[
            "aeon",
            "sessions",
            "--agent",
            "gemini-cli",
            "--json"
        ])),
        Ok(Mode::Sessions(agent, None)) if agent.name() == "Gemini-CLI"
    ));
    let mut argv = args(&["aeon", "sessions", "--agent", "codex", "--json"]);
    assert!(matches!(
        parse(argv.clone()),
        Ok(Mode::Sessions(agent, None)) if agent.name() == "Codex"
    ));
    argv.extend(args(&["--since", "2026-01-01T01:00:00+01:00"]));
    assert!(
        matches!(parse(argv.clone()),Ok(Mode::Sessions(agent,Some(t))) if agent.name() == "Codex" && t.timestamp()==1767225600)
    );
    argv.pop();
    argv.push("invalid".into());
    assert!(parse(argv).is_err());
    assert!(parse(args(&["aeon", "sessions", "--agent", "codex"])).is_err());
    assert!(parse(args(&["aeon", "sessions", "--agent", "other", "--json"])).is_err());
}

#[test]
fn stop_requires_one_valid_run_id() {
    assert!(matches!(
        parse(args(&["aeon", "stop", "r1", "--root", "other"])),
        Ok(Mode::Supervise { command: aeon::run::supervise::Command::Stop(id), root, .. })
            if id == "r1" && root == std::path::Path::new("other")
    ));
    for id in ["", "bad\nid", &"x".repeat(257)] {
        assert!(parse(args(&["aeon", "stop", id])).is_err());
    }
    assert!(parse(args(&["aeon", "stop"])).is_err());
    assert!(parse(args(&["aeon", "stop", "a", "b"])).is_err());
}

#[test]
fn pause_and_resume_select_runs() {
    for verb in ["pause", "resume"] {
        for selector in [
            &[][..],
            &["--agent", "Codex"],
            &["--task", "T1"],
            &["run-1"],
        ] {
            let mut words = vec!["aeon", verb];
            if verb == "pause" {
                words.push("50m");
            }
            words.extend(selector);
            words.push("--json");
            assert!(parse(args(&words)).is_ok(), "{words:?}");
        }
        assert!(parse(args(&["aeon", verb, "--agent", "a", "--task", "T"])).is_err());
    }
    for bad in ["0m", "100000000000000000000h", "-1m", "2days"] {
        assert!(parse(args(&["aeon", "pause", bad])).is_err(), "{bad}");
    }
}

#[test]
fn a_task_is_frozen_halted_and_ranked_by_name() {
    use aeon::run::acts::{Deed, Level};
    let does = |words: &[&str]| {
        let words: Vec<_> = ["aeon"].iter().chain(words).copied().collect();
        match parse(args(&words)) {
            Ok(Mode::Act { deed, name, logs }) => Some((deed, name, logs)),
            Ok(_) => panic!("{words:?}"),
            Err(_) => None,
        }
    };
    for (verb, deed) in [
        ("freeze", Deed::Freeze),
        ("halt", Deed::Halt),
        ("slow", Deed::Slow(25)),
    ] {
        assert_eq!(does(&[verb, "T1"]), Some((deed, "T1".into(), None)));
        let logs = Some("logs".into());
        assert_eq!(
            does(&[verb, "T1", "--root", "logs"]),
            Some((deed, "T1".into(), logs))
        );
        for bad in [
            &[verb][..],
            &[verb, "a", "b"],
            &[verb, ""],
            &[verb, "a", "--x"],
        ] {
            assert_eq!(does(bad), None, "{bad:?}");
        }
    }
    assert_eq!(
        does(&["resume", "T1", "--root", "logs"]),
        Some((Deed::Resume, "T1".into(), Some("logs".into())))
    );
    let low = Deed::Priority(Level::Low);
    assert_eq!(
        does(&["priority", "T1", "low"]),
        Some((low, "T1".into(), None))
    );
    for bad in [
        &["priority", "T1"][..],
        &["priority", "T1", "realtime"],
        &["priority"],
    ] {
        assert_eq!(does(bad), None, "{bad:?}");
    }
    let full = Some((Deed::FullSpeed, "T1".to_owned(), None));
    assert_eq!(does(&["slow", "--off", "T1"]), full);
    assert_eq!(does(&["slow", "T1", "--off"]), full);
    for (cpu, good) in [
        ("5", true),
        ("90", true),
        ("4", false),
        ("91", false),
        ("x", false),
    ] {
        let slow = does(&["slow", "T1", "--cpu", cpu]);
        assert_eq!(slow.is_some(), good, "{cpu}");
        assert_eq!(does(&["freeze", "T1", "--cpu", cpu]), None);
    }
    assert_eq!(does(&["slow", "T1", "--off", "--cpu", "50"]), None);
    assert_eq!(does(&["halt", "T1", "--off"]), None);
}

#[test]
fn hibernate_and_wake_take_their_words_and_are_off_until_tested() {
    use aeon::run::hibernate::{Ask, Who};
    let asks = |words: &[&str]| {
        let words: Vec<_> = ["aeon"].iter().chain(words).copied().collect();
        match parse(args(&words)) {
            Ok(Mode::Sleep(command)) => Some(command),
            Ok(_) => panic!("{words:?}"),
            Err(_) => None,
        }
    };
    let sleep = asks(&["hibernate", "T1", "2h", "--json"]).unwrap();
    assert_eq!(sleep.who, Who::Name("T1".into()));
    assert_eq!(sleep.ask, Ask::Sleep(Some(7_200_000), false));
    assert!(sleep.json);
    assert_eq!(asks(&["wake", "--all"]).unwrap().ask, Ask::Wake);
    assert_eq!(asks(&["hibernate", "r1", "--trim"]).unwrap().ask, Ask::Trim);
    for bad in [
        &["hibernate"][..],
        &["wake"],
        &["hibernate", "a", "b"],
        &["wake", "r1", "2h"],
        &["wake", "r1", "--trim"],
        &["hibernate", "--all", "--trim"],
    ] {
        assert_eq!(asks(bad), None, "{bad:?}");
    }
    // Off like the other acts: a trial turns them on. What only reads may
    // always be asked.
    let off =
        |words: &[&str], trial: &str| sleep_off(&asks(words).unwrap(), |_| Some(trial.to_owned()));
    for acts in [
        &["hibernate", "r1"][..],
        &["hibernate", "--all", "2h"],
        &["hibernate", "r1", "--trim"],
        &["wake", "r1"],
    ] {
        assert!(off(acts, "0"), "{acts:?}");
        assert!(!off(acts, "1"), "{acts:?}");
    }
    for reads in [
        &["hibernate", "--list"][..],
        &["hibernate", "--tools"],
        &["hibernate", "r1", "--dry-run"],
    ] {
        assert!(!off(reads, "0"), "{reads:?}");
    }
    // What `aeon wake` starts: the run that sleeps is all it is told.
    let wakes = |words: &[&str]| match parse(args(words)) {
        Ok(Mode::Wake { id, due }) => Some((id, due)),
        Ok(_) => panic!("{words:?}"),
        Err(_) => None,
    };
    let run = |due| Some(("r1".to_owned(), due));
    assert_eq!(wakes(&["aeon", "run", "--wake", "r1"]), run(false));
    assert_eq!(
        wakes(&["aeon", "run", "--wake", "r1", "--when-due"]),
        run(true)
    );
    assert_eq!(
        wakes(&["aeon", "run", "--wake", "r1", "--agent", "A"]),
        None
    );
    assert_eq!(wakes(&["aeon", "run", "--wake"]), None);
}

#[test]
fn signal_reaches_the_control_table() {
    // Every signal with a control is accepted, the rest refused.
    for sig in [
        "TERM", "SIGINT", "HUP", "QUIT", "KILL", "USR1", "USR2", "STOP", "TSTP", "CONT",
    ] {
        let want = aeon::signals::by_name(sig).unwrap();
        assert!(
            matches!(
                parse(args(&["aeon", "signal", "r1", sig])),
                Ok(Mode::Supervise { command: aeon::run::supervise::Command::Signal(id, s), .. })
                    if id == "r1" && s == want
            ),
            "{sig}"
        );
    }
    for sig in ["CHLD", "PIPE", "TTIN", "WINCH", "NOPE"] {
        assert!(
            parse(args(&["aeon", "signal", "r1", sig])).is_err(),
            "{sig}"
        );
    }
    assert!(parse(args(&["aeon", "signal", "r1"])).is_err());
    assert!(parse(args(&["aeon", "signal"])).is_err());
}

#[test]
fn quota_args() {
    assert!(matches!(
        parse(args(&["aeon", "quota"])),
        Ok(Mode::Quota(_, false))
    ));
    assert!(matches!(
        parse(args(&["aeon", "quota", "--json"])),
        Ok(Mode::Quota(_, true))
    ));
    assert!(parse(args(&["aeon", "quota", "--json", "extra"])).is_err());
}

#[test]
fn ledger_requires_one_file_and_json() {
    assert!(
        matches!(parse(args(&["aeon", "ledger", "--json", "week.jsonl"])),
        Ok(Mode::Ledger(ledger::Command::File(path))) if path == std::path::Path::new("week.jsonl"))
    );
    assert!(parse(args(&["aeon", "ledger", "week.jsonl"])).is_err());
    assert!(parse(args(&["aeon", "ledger", "--json"])).is_err());
}

#[test]
fn a_command_that_reads_its_words_itself_gets_all_of_them() {
    let Mode::Words(_, values) = parse(args(&["aeon", "market", "show", "--json"])).unwrap() else {
        panic!("expected market")
    };
    assert_eq!(values, args(&["show", "--json"]));
}

#[test]
fn rejects_a_run_without_a_command() {
    let err = parse(args(&["aeon", "run", "--agent", "Grok"])).unwrap_err();
    assert!(matches!(err, CliError::Usage(_)));
}

#[test]
fn rating_is_a_read_only_report() {
    assert!(matches!(
        parse(args(&["aeon","rating","--history","--agent","Codex","--role","coder","--json"])),
        Ok(Mode::Report(aeon::report::Invocation::Rating {
            agent: Some(a), role: Some(r), history: true, json: true, ..
        })) if a == "Codex" && r == "coder"
    ));
    use aeon::report::Of;
    for (flags, asked) in [
        (&["--host", "desk"][..], Of::Host("desk".into())),
        (&["--by-host"], Of::Each),
    ] {
        let all = [&["aeon", "rating"], flags].concat();
        assert!(matches!(
            parse(args(&all)),
            Ok(Mode::Report(aeon::report::Invocation::Rating { of, .. })) if of == asked
        ));
    }
    for flags in [
        "--agent --json",
        "--history --history",
        "--mode benchmark",
        "--minutes 10",
        "--role",
        "--host",
        "--host desk --by-host",
    ] {
        assert!(
            parse(args(
                &format!("aeon rating {flags}")
                    .split_whitespace()
                    .collect::<Vec<_>>()
            ))
            .is_err()
        );
    }
}

#[test]
fn report_args_and_ledger_alias() {
    use aeon::report::{Format, Invocation};
    let Mode::Report(Invocation::Show {
        name,
        format,
        root,
        day,
        of: aeon::report::Of::All,
    }) = parse(args(&["aeon", "report", "ledger", "json", "--root", "R"])).unwrap()
    else {
        panic!("report")
    };
    assert_eq!(
        (name.as_str(), format, root.clone(), day),
        ("ledger", Format::Json, PathBuf::from("R"), None)
    );
    assert!(matches!(
        parse(args(&["aeon", "ledger", "report", "--json", "--root", "R"])),
        Ok(Mode::Report(Invocation::Show { root: r, format: Format::Json, .. })) if r == root
    ));
    assert!(matches!(
        parse(args(&["aeon", "report", "list"])),
        Ok(Mode::Report(Invocation::List))
    ));
    assert!(parse(args(&["aeon", "report"])).is_err());
    // the alias runs the same invocation as `report ledger json|text`
    for (alias, word) in [
        (
            &["aeon", "ledger", "report", "--root", "R", "--json"][..],
            "json",
        ),
        (&["aeon", "ledger", "report", "--root", "R"][..], "text"),
    ] {
        let Ok(Mode::Report(short)) = parse(args(alias)) else {
            panic!("alias")
        };
        let Ok(Mode::Report(inv)) = parse(args(&["aeon", "report", "ledger", word, "--root", "R"]))
        else {
            panic!("report")
        };
        assert_eq!(short, inv);
    }
    assert!(USAGE.contains("aeon report NAME"));
    assert!(USAGE.contains("report agent --agent NAME"));
}

/// Commands without a `--root` flag read the state dir as the others do,
/// never the folder they were started in.
#[test]
fn quota_history_and_export_read_the_state_dir() {
    let state = aeon::store::default_root();
    for line in [
        &["aeon", "quota"][..],
        &["aeon", "quota", "--json"],
        &["aeon", "history", "--json"],
        &["aeon", "history", "--json", "--days", "7"],
        &["aeon", "export", "--brief", "out.json"],
    ] {
        let root = match parse(args(line)).unwrap() {
            Mode::Quota(root, _) | Mode::History(root, _) | Mode::Export(root, _, _) => root,
            other => panic!("{other:?}"),
        };
        assert_eq!(root, state, "{line:?}");
    }
}

/// Words as one line, without the name of the program.
fn asked(line: &str) -> Result<Mode, CliError> {
    super::parse(&args(&line.split_whitespace().collect::<Vec<_>>()))
}

struct Closed(io::ErrorKind);

impl Write for Closed {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(self.0.into())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_reader_that_has_seen_enough_is_no_error() {
    let mut out = Vec::new();
    assert!(print(&mut out, "a\n").unwrap());
    assert_eq!(out, b"a\n");
    assert!(!print(&mut Closed(io::ErrorKind::BrokenPipe), "a\n").unwrap());
    assert!(print(&mut Closed(io::ErrorKind::StorageFull), "a\n").is_err());
}

#[test]
fn a_wrong_command_line_ends_with_2_and_the_lines_of_the_command() {
    let ends = |line: &str| {
        let words: Vec<_> = line.split_whitespace().chain([""; 2]).collect();
        let done = asked(line).and_then(Mode::carry_out);
        failed(words[0], words[1], done.unwrap_err())
    };
    let shows = |line: &str, (said, why, code): Told, lines: usize| {
        assert_eq!((said.as_str(), code), ("", 2), "{line}: {why:?}");
        let why = why.unwrap();
        assert!(
            why.starts_with("wrong command line\n\naeon "),
            "{line}: {why}"
        );
        let shown = why.lines().filter(|l| l.starts_with("aeon ")).count();
        assert_eq!(shown, lines, "{line}: {why}");
    };
    // Inside a run, where these tests may run, these are refused before their
    // words are looked at. That the owner is told that they are wrong is
    // tested in the library; here it is what the program makes of that.
    for (line, lines) in [
        ("identity create", 2),
        ("identity lookup --save x", 3),
        ("identity source add x", 3),
        ("identity keyring attach", 3),
        ("host name", 1),
    ] {
        assert!(matches!(asked(line), Ok(Mode::Words(..))), "{line}");
        let (name, rest) = line.split_once(' ').unwrap();
        let action = rest.split(' ').next().unwrap();
        let wrong = CliError::from(WRONG_WORDS.to_owned());
        shows(line, failed(name, action, wrong), lines);
    }
    for (line, lines) in [
        ("identity lookup", 3),
        ("host list x", 1),
        ("strike", 4),
        ("strike R1", 4),
        ("invalidate --list a b", 1),
        ("flag R1 --reason x", 3),
        ("validate", 1),
        ("dispute", 3),
        ("record", 7),
        ("record event", 1),
        ("log", 2),
        ("target Claude", 3),
        ("ledger head x", 1),
        ("ledger anchor add", 5),
        ("ledger cost", 1),
        ("report", 3),
        ("profile", 1),
        ("prompt", 5),
        ("queue tag", 1),
        ("agents", 5),
        ("market show", 1),
        ("tune", 3),
        ("top now", 4),
    ] {
        shows(line, ends(line), lines);
    }
    // What is wrong in it is said, when it can be.
    for (line, said) in [
        (
            "bench run --mode benchmark --agent A --trials 0",
            "--trials 0: must be 1 to 10",
        ),
        ("bench run --mode benchmark", "bench run needs --agent"),
        ("bench report", "bench report needs --json"),
        ("prompt compile T1 --level 11", "--level must be 0-10"),
        ("record instance --agent A", "missing --client"),
        ("strike R1 --reason x --fault y", "--fault is setup"),
        ("report hourly --day x", "--day x: expected"),
        ("ledger nightly --budget x", "wrong command line"),
        ("ledger audit --root", "--root needs a value"),
        ("market refresh --date", "--date needs a value"),
        ("mcp more", "wrong command line"),
        ("profile --json more", "wrong command line"),
        ("agents set A --retired maybe", "wrong command line"),
    ] {
        let (out, why, code) = ends(line);
        assert_eq!((out.as_str(), code), ("", 2), "{line}: {why:?}");
        let why = why.unwrap();
        assert!(why.starts_with(said), "{line}: {why}");
        assert!(why.contains("\n\naeon "), "{line}: {why}");
    }
    // What was right and failed says why, and ends with 1.
    let (_, why, code) = ends("ledger --json no-such-file");
    assert_eq!(code, 1);
    assert!(!why.unwrap().contains("--help"));
}

#[test]
fn help_is_there_for_each_command() {
    let help = |line: &str| match asked(line) {
        Ok(Mode::Say(text)) => text,
        other => panic!("{line}: {other:?}"),
    };
    for all in ["help", "--help", "-h"] {
        assert!(help(all) == format!("{USAGE}\n\n{NOTES}\n"), "{all}");
    }
    for command in completions::commands() {
        let (name, action) = (command.name, command.action);
        if name.starts_with('-') || name == "help" {
            continue;
        }
        let shown = help(&format!("{name} {action} --help"));
        assert!(shown == help(&format!("help {name} {action}")), "{shown}");
        assert!(shown == help(&format!("{name} {action} -h")), "{shown}");
        assert!(shown.starts_with("aeon "), "{shown}");
    }
    assert_eq!(help("ledger --help"), help("help ledger"));
    assert_eq!(help("market -h"), help("help market"));
    assert!(help("run --agent A --help").starts_with("aeon run "));
    // Not where it is a value, or meant for the command of a run.
    for other in ["strike R1 --reason --help", "bench run -- tool --help"] {
        assert!(matches!(asked(other), Ok(Mode::Words(..))), "{other}");
    }
    for wrong in ["help nonsense", "nonsense --help", "nonsense"] {
        assert!(matches!(asked(wrong), Err(CliError::Usage(_))), "{wrong}");
    }
}

/// Of a run and of an event; the flag stands over what the task file says.
#[test]
fn a_name_a_reviewer_and_a_time_are_read_from_the_command_line() {
    let root = aeon::scratch::test_dir("cli-title");
    let file = root.join("task.json");
    let task = r#"{"id":"T1::Reef","metadata":{"liminal.agent":"A","liminal.title":"old"}}"#;
    std::fs::write(&file, task).unwrap();
    let file = file.to_str().unwrap();
    let plain = [
        "--agent", "A", "--task", "T1::Reef", "--run-id", "r", "--log", "logs/r",
    ];
    for task in [&plain[..], &["--a2a", file]] {
        let words = [
            &["aeon", "run", "--title", "tide tables"],
            task,
            &["--", "x"],
        ];
        let Ok(Mode::Run(run)) = parse(args(&words.concat())) else {
            panic!("{task:?}")
        };
        assert_eq!(run.0.meta("liminal.title"), Some("tide tables"), "{task:?}");
    }
    let landed = "aeon event change.merged --task T1::Reef --reviewer Marlin";
    let mut landed: Vec<_> = landed.split(' ').collect();
    landed.extend(["--title", "tide tables", "--at", "2026-12-21T08:00:00Z"]);
    let Ok(Mode::Event(event)) = parse(args(&landed)) else {
        panic!("a landing")
    };
    assert_eq!(event.title.as_deref(), Some("tide tables"));
    let detail = &event.detail;
    assert_eq!(detail.reviewer.as_deref(), Some("Marlin"));
    assert_eq!(detail.at.as_deref(), Some("2026-12-21T08:00:00Z"));
    for wrong in [
        "event change.merged --task T1 --at noon",
        "event change.merged --task T1 --title --reviewer",
        "event change.created --task T1 --reviewer Marlin",
        "event change.reviewed --task T1 --at 2026-12-21T08:00:00Z",
    ] {
        assert!(matches!(asked(wrong), Err(CliError::Usage(_))), "{wrong}");
    }
    // The time is held against the clock and the records before it is written.
    let late = asked("event change.merged --task T1 --at 2999-01-01T00:00:00Z");
    let late = late.and_then(|mode| run::listed(mode, &root));
    assert!(
        matches!(&late, Err(CliError::Usage(why)) if why.contains("later than now")),
        "{late:?}"
    );
}

#[test]
fn options_stand_in_any_order_and_nothing_is_left_over() {
    for (line, same) in [
        ("ledger cost --root D --json", "ledger cost --json --root D"),
        ("history --days 7 --json", "history --json --days 7"),
        ("run --root D --explain R1", "run --explain R1 --root D"),
        ("run --explain --json R1", "run --explain R1 --json"),
        (
            "machine record --json --minutes 5",
            "machine record --minutes 5 --json",
        ),
        (
            "event --task T1 change.merged",
            "event change.merged --task T1",
        ),
    ] {
        let [one, other] = [line, same].map(|l| format!("{:?}", asked(l).unwrap()));
        assert_eq!(one, other);
    }
    for line in [
        "ledger build --root D more",
        "ledger build more",
        "ledger cost --json --root D more",
        "ledger report more",
        "ledger survival more",
        "ledger archive more",
        "ledger --json F more",
        "history --json more",
        "doctor --json more",
        "scan --root D more",
        "run --explain R1 R2",
        "run --explain R1 --agent A",
        "machine off now",
        "quota --root D",
    ] {
        assert!(matches!(asked(line), Err(CliError::Usage(_))), "{line}");
    }
}

/// The variable goes before the settings file.
#[test]
fn the_level_of_the_log_is_that_of_the_variable_then_of_the_settings() {
    for (variable, settings, level) in [
        (None, None, None),
        (None, Some("info"), Some("info")),
        (Some(""), Some("info"), Some("info")),
        (Some("warn"), Some("info"), Some("warn")),
    ] {
        let is = of_both(variable.map(OsString::from), settings);
        assert_eq!(is, level.map(OsString::from), "{variable:?} {settings:?}");
    }
}

#[test]
fn with_the_rights_a_command_that_starts_a_program_refuses_unless_it_says_so() {
    let said = |name: &str, flagged, held| with_rights(name, flagged, held);
    for name in STARTS {
        // Without the rights nothing changes, with the word or without.
        assert!(matches!(said(name, false, false), Ok(false)), "{name}");
        assert!(matches!(said(name, true, false), Ok(true)), "{name}");
        // With them it refuses in one sentence that names the way out.
        let Err(CliError::Run(why)) = said(name, false, true) else {
            panic!("aeon {name} went on with the rights");
        };
        let why = why.to_string();
        assert!(!why.contains('\n'), "{why}");
        assert!(why.contains(&format!("`aeon {name}`")), "{why}");
        assert!(why.contains("--with-rights on this command"), "{why}");
        assert!(matches!(said(name, true, true), Ok(true)), "{name}");
    }
    // The view and what only reads go on, and take no such word.
    for name in ["", "top", "report", "freeze", "halt", "priority", "ledger"] {
        assert!(matches!(said(name, false, true), Ok(false)), "{name}");
        assert!(
            matches!(said(name, true, true), Err(CliError::Usage(_))),
            "{name}"
        );
    }
}

#[test]
fn the_word_for_the_rights_counts_only_among_aeons_own_words() {
    let flag = |words: &[&str]| flag_of(args(words));
    let (left, flagged) = flag(&["run", "--with-rights", "--agent", "A", "--", "tool"]);
    assert!(flagged);
    assert_eq!(left, args(&["run", "--agent", "A", "--", "tool"]));
    // After `--` it is a word of the program that is started.
    let words = ["run", "--agent", "A", "--", "tool", "--with-rights"];
    assert_eq!(flag(&words), (args(&words), false));
    assert_eq!(flag(&["top"]), (args(&["top"]), false));
    assert_eq!(flag(&[]), (Vec::new(), false));
}
