// SPDX-License-Identifier: BSD-3-Clause
use super::*;

struct Tmp(crate::scratch::Scratch);
impl Tmp {
    fn path(&self) -> &Path {
        &self.0
    }
}
fn tree() -> Tmp {
    let d = crate::scratch::test_dir("discover");
    Tmp(d)
}

fn touch(p: &Path) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, b"").unwrap();
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    }
}

struct Canned(BTreeMap<String, String>);
impl Runner for Canned {
    fn output(&mut self, program: &Path, args: &[&str], _: Duration) -> Option<String> {
        let stem = program.file_stem()?.to_str()?.to_owned();
        self.0.get(&format!("{stem} {}", args.join(" "))).cloned()
    }
}

#[test]
fn a_fixture_tree_finds_the_clis() {
    let t = tree();
    let a = t.path().join("a");
    let b = t.path().join("b");
    touch(&b.join(exe("claude")));
    touch(&a.join(exe("codex")));
    touch(&b.join(exe("codex")));
    touch(&a.join(exe("agy")));
    touch(&a.join("unrelated"));
    std::fs::create_dir_all(a.join(exe("grok"))).unwrap(); // a dir, not a file
    let found = scan(CLIS, &[a.clone(), b.clone()]);
    let names: Vec<_> = found.iter().map(|f| f.cli).collect();
    assert_eq!(names, ["claude", "codex", "agy"]);
    assert_eq!(found[1].path, a.join(exe("codex")));
}

#[test]
fn search_dirs_have_path_then_home_places_and_none_that_depends_on_where_one_is() {
    let root = Path::new(if cfg!(windows) { "C:\\" } else { "/" });
    let (x, y) = (root.join("x"), root.join("y"));
    let here = ["", ".", "bin", "../bin"].map(PathBuf::from);
    let path = [&x, &here[0], &here[1], &y, &here[2], &here[3], &x];
    let path = std::env::join_paths(path).unwrap();
    let home = root.join("h");
    let d = search_dirs(Some(path), Some(&home));
    assert_eq!(d[..2], [x, y]);
    assert_eq!(d[2], home.join(".local/bin"));
    assert!(d.iter().all(|d| d.is_absolute()));
    // A home that is not absolute gives none either.
    let d = search_dirs(None, Some(Path::new("h")));
    assert!(d.iter().all(|d| d.is_absolute()));
}

#[test]
fn versions_are_parsed() {
    assert_eq!(
        parse_version("2.1.3 (Claude Code)").as_deref(),
        Some("2.1.3")
    );
    assert_eq!(
        parse_version("codex-cli v0.98.0\n").as_deref(),
        Some("0.98.0")
    );
    assert_eq!(
        parse_version("ollama version is 0.13.1").as_deref(),
        Some("0.13.1")
    );
    assert_eq!(parse_version("no version here."), None);
    let odd = "0.98.0-alpha.3+build.7";
    assert_eq!(parse_version(odd).as_deref(), Some(odd));
    for release in ["0.8.5.post1", "1.2rc1", "0.8.5.dev12+g1a2b3c4", "1.2.3b2"] {
        let said = format!("INFO vllm {release}");
        assert_eq!(parse_version(&said).as_deref(), Some(release));
    }
    // The version goes into the ledger: what only looks like one does not.
    for other in [
        "1.someone@example.com",
        "0.1b2c3d4e5f",
        "post1.2",
        "1.2.someone",
        "1.2.post",
        "127.0.0.1.example.com",
        "12345678901.2",
        "1.2.3.4.5",
        "1.2-a-word-that-is-longer-than-any",
        "1.2-a/b",
        "7.",
        "1.2.3 1.2/home/someone",
    ] {
        let version = parse_version(other);
        assert!(
            version.is_none() || version.as_deref() == Some("1.2.3"),
            "{version:?}"
        );
    }
}

/// Windows and the WSL may share a state dir: each finds tools of its own.
#[test]
fn each_system_account_has_a_list_of_its_own() {
    let row = |os: Option<&str>, version: Option<&str>, at: &str| Installed {
        cli: "codex".into(),
        path: "p".into(),
        version: version.map(Into::into),
        os_account: os.map(Into::into),
        probe: NOT_ASKED.into(),
        first_seen: at.into(),
        last_seen: at.into(),
        ..Installed::default()
    };
    let (one, two) = (Some("a-111111"), Some("a-222222"));
    let mut told = row(one, Some("1.0"), "1");
    told.signed_in = Some(true);
    told.account_mark = Some("p-111111".into());
    told.probe = "2 readings".into();
    let both = merge(vec![told], vec![row(two, Some("2.0"), "2")]);
    assert_eq!(both.len(), 2);
    // What it does not tell this time is as it was.
    let again = merge(both, vec![row(one, None, "3")]);
    let mine = again
        .iter()
        .find(|i| i.os_account.as_deref() == one)
        .unwrap();
    let seen = (mine.first_seen.as_str(), mine.last_seen.as_str());
    assert_eq!((mine.version.as_deref(), seen), (Some("1.0"), ("1", "3")));
    assert_eq!(
        (mine.signed_in, mine.account_mark.as_deref()),
        (Some(true), Some("p-111111"))
    );
    assert_eq!(mine.probe, "2 readings");
    // Signed out, it has no account any more.
    let mut out = row(one, None, "4");
    out.signed_in = Some(false);
    let after = merge(again, vec![out]);
    let mine = after
        .iter()
        .find(|i| i.os_account.as_deref() == one)
        .unwrap();
    assert_eq!(
        (mine.signed_in, mine.account_mark.as_deref()),
        (Some(false), None)
    );
    // A row from before accounts were told apart is the first one's to scan.
    let old = merge(
        vec![row(None, Some("0.9"), "0")],
        vec![row(one, Some("1.0"), "5")],
    );
    assert_eq!((old.len(), old[0].first_seen.as_str()), (1, "0"));

    let root = tree();
    std::fs::write(root.path().join("account-salt"), "1".repeat(64)).unwrap();
    let me = crate::tools::me(root.path());
    let own = row(me.as_deref(), Some("3.0"), "6");
    update(root.path(), |_| {
        vec![own.clone(), row(one, Some("1.0"), "1")]
    })
    .unwrap();
    assert_eq!(load(root.path()), [own]);
    let shown = installed(root.path(), true).unwrap();
    assert!(
        shown.contains("3.0") && !shown.contains("a-111111"),
        "{shown}"
    );
}

#[test]
fn survey_versions_probes_and_records() {
    const T: &[Cli] = &[
        Cli {
            name: "codex",
            agent: "Codex",
            provider: "openai",
            executables: &["codex"],
            version: &["--version"],
            probe: Some(Probe {
                command: &["x", "usage"],
                windows: &["weekly"],
                parse: |out, _| match out.strip_prefix("weekly 30% until ") {
                    Some(reset) => Ok((30., reset.into())),
                    None => Err("no figure"),
                },
            }),
        },
        Cli {
            name: "claude",
            agent: "Claude",
            provider: "anthropic",
            executables: &["claude"],
            version: &["--version"],
            probe: None,
        },
    ];
    let t = tree();
    touch(&t.path().join(exe("codex")));
    touch(&t.path().join(exe("claude")));
    let mut r = Canned(BTreeMap::from([
        ("codex --version".into(), "codex-cli 0.98.0".into()),
        (
            "codex usage".into(),
            "weekly 30% until 2026-12-28T00:00:00Z".into(),
        ),
        ("claude --version".into(), "2.1.3 (Claude Code)".into()),
    ]));
    let at = "2026-12-21T10:00:00Z";
    let (list, events) = survey(T, &[t.path().to_owned()], &mut r, at);
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].version.as_deref(), Some("0.98.0"));
    assert!(list[0].probe.contains("1 readings"));
    assert_eq!(list[1].probe, "installed, no probe");
    assert_eq!(events.len(), 1);
    let root = tree();
    for e in events {
        crate::store::record::append(root.path(), e).unwrap();
    }
    let now = chrono::DateTime::parse_from_rfc3339(at).unwrap().to_utc();
    let usage = crate::store::readings(root.path(), now);
    assert!(usage.contains_key("Codex"), "{:?}", usage.keys());
}

#[test]
fn the_installed_table_is_the_last_scans() {
    let home = tree();
    let e = installed(home.path(), false).unwrap_err().to_string();
    assert!(e.contains("no scan is stored yet") && e.contains("`aeon scan`"));
    let row = |cli: &str, version: Option<&str>| Installed {
        cli: cli.into(),
        path: format!("/bin/{cli}"),
        version: version.map(Into::into),
        provider: "openai".into(),
        probe: "installed, no probe".into(),
        first_seen: "2026-12-20T00:00:00Z".into(),
        last_seen: "2026-12-21T00:00:00Z".into(),
        ..Installed::default()
    };
    let rows = [row("codex", Some("0.98.0")), row("other", None)];
    let path = installed_file(home.path());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let stored = Value::Array(rows.iter().map(Installed::to_json).collect());
    std::fs::write(&path, stored.to_string()).unwrap();
    let table = installed(home.path(), false).unwrap();
    let words: Vec<Vec<_>> = table
        .lines()
        .map(|l| l.split_whitespace().collect())
        .collect();
    assert_eq!(words[0], ["NAME", "VERSION", "PROVIDER", "PROBE", "PATH"]);
    let probe = ["installed,", "no", "probe"];
    let line = |cli, version, path| [&[cli, version, "openai"], &probe[..], &[path]].concat();
    assert_eq!(words[1], line("codex", "0.98.0", "/bin/codex"));
    assert_eq!(words[2], line("other", "?", "/bin/other"));
    assert_eq!(words.len(), 3);
    let json: Value = serde_json::from_str(&installed(home.path(), true).unwrap()).unwrap();
    assert_eq!(json, stored);
    std::fs::write(&path, "{\"a\":").unwrap();
    let e = installed(home.path(), true).unwrap_err().to_string();
    assert!(e.contains("installed.json"), "{e}");
}

#[test]
fn refused_probe_is_recorded_and_the_last_reading_stays_marked() {
    const T: &[Cli] = &[Cli {
        name: "grok",
        agent: "Grok",
        provider: "xai",
        executables: &["grok"],
        version: &["--version"],
        probe: Some(GROK_USAGE),
    }];
    let t = tree();
    touch(&t.path().join(exe("grok")));
    let mut r = Canned(BTreeMap::from([
        ("grok --version".into(), "grok 1.0.112".into()),
        (
            "grok usage --json".into(),
            "`grok usage` can't show your plan's usage here yet. Run /usage inside grok instead."
                .into(),
        ),
    ]));
    let root = tree();
    let old = Reading {
        window: "weekly",
        used_pct: 12.,
        resets_at: "2026-12-24T00:00:00Z".into(),
    };
    crate::store::record::append(
        root.path(),
        reading_event("Grok", &old, "2026-12-17T10:00:00Z"),
    )
    .unwrap();
    let at = "2026-12-21T10:00:00Z";
    let (_, events) = survey(T, &[t.path().to_owned()], &mut r, at);
    assert_eq!(events.len(), 1);
    assert!(events[0]["failed"].is_string() && !events[0].contains_key("used_pct"));
    for e in events {
        crate::store::record::append(root.path(), e).unwrap();
    }
    let now = chrono::DateTime::parse_from_rfc3339(at).unwrap().to_utc();
    let usage = crate::store::readings(root.path(), now);
    let grok = &usage["Grok"];
    assert_eq!((grok.balance(), grok.pace), ("88%".into(), "behind"));
    let note = grok.note(now);
    assert_eq!(note.as_deref(), Some("read 4d ago, probe failed"));
}

#[test]
fn merge_keeps_first_seen_and_saves() {
    let i = |v: &str, f: &str| Installed {
        cli: "codex".into(),
        path: "p".into(),
        version: Some(v.into()),
        provider: "openai".into(),
        probe: String::new(),
        first_seen: f.into(),
        last_seen: f.into(),
        ..Installed::default()
    };
    let m = merge(
        vec![i("1.0", "2026-12-01T00:00:00Z")],
        vec![i("2.0", "2026-12-21T00:00:00Z")],
    );
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].first_seen, "2026-12-01T00:00:00Z");
    assert_eq!(m[0].last_seen, "2026-12-21T00:00:00Z");
    assert_eq!(m[0].version.as_deref(), Some("2.0"));
    let root = tree();
    update(root.path(), |_| m.clone()).unwrap();
    assert_eq!(load(root.path()), m);
    // A damaged file is no empty list: what it held is not written over.
    let path = installed_file(root.path());
    std::fs::write(&path, "[{").unwrap();
    let why = update(root.path(), |_| m.clone()).unwrap_err().to_string();
    assert!(why.contains("installed.json"), "{why}");
    assert_eq!(std::fs::read(&path).unwrap(), b"[{");
}

#[test]
fn those_who_change_the_list_at_once_lose_nothing() {
    let root = tree();
    let row = |n: usize| Installed {
        cli: format!("cli{n}"),
        path: "p".into(),
        version: None,
        provider: String::new(),
        probe: String::new(),
        first_seen: String::new(),
        last_seen: String::new(),
        ..Installed::default()
    };
    std::thread::scope(|s| {
        for n in 0..8 {
            let root = root.path();
            s.spawn(move || update(root, |old| merge(old, vec![row(n)])).unwrap());
        }
    });
    assert_eq!(load(root.path()), (0..8).map(row).collect::<Vec<_>>());
}

#[test]
fn grok_and_agy_probes_turn_into_readings() {
    let grok = r#"{"status":"ok","partialFailure":null,"period":"weekly","usedPercent":61.5,"resetsAt":"2026-12-28T00:00:00Z"}"#;
    let rs = probe_readings(&GROK_USAGE, grok);
    assert_eq!(rs.len(), 1);
    assert_eq!((rs[0].window, rs[0].used_pct), ("weekly", 61.5));
    assert!(rs[0].resets_at.starts_with("2026-12-28T00:00:00"));
    assert!(probe_readings(&GROK_USAGE, "not json").is_empty());
    let agy = "Gemini Models\tWeekly Limit Remaining\t75%\t2026-12-28T00:00:00Z\n\
               Gemini Models\tFive Hour Limit Remaining\t10%\t2026-12-21T15:00:00Z\n";
    let rs = probe_readings(&AGY_USAGE, agy);
    let got: Vec<_> = rs.iter().map(|r| (r.window, r.used_pct)).collect();
    assert_eq!(got, [("weekly", 25.), ("5h", 90.)]);
    // Only those two have a usage command.
    let by = |n: &str| CLIS.iter().find(|c| c.name == n).unwrap();
    assert_eq!(by("grok").probe.unwrap().command[1..], ["usage", "--json"]);
    assert_eq!(by("agy").probe.unwrap().command[1..], ["usage"]);
    assert!(by("gemini").probe.is_none() && by("ollama").probe.is_none());
    assert!(by("claude").probe.is_none() && by("codex").probe.is_none());
}

/// `grok usage --json` of Grok 2.0.25, as printed.
const GROK_2: &str = r#"{
  "status": "ok",
  "plan": "Premium",
  "period": "weekly",
  "usedPercent": 3.401950162513543,
  "resetsAt": "2026-12-28T18:04:11Z",
  "payAsYouGo": {
"mode": "unlimited",
"usedCents": 0
  },
  "partialFailure": null
}
"#;

#[test]
fn a_fractional_grok_reading_is_kept_whole_and_shown_rounded() {
    let rs = probe_readings(&GROK_USAGE, GROK_2);
    assert_eq!(rs.len(), 1);
    assert_eq!(
        (rs[0].window, rs[0].used_pct),
        ("weekly", 3.401950162513543)
    );
    assert_eq!(rs[0].resets_at, "2026-12-28T18:04:11.000000000Z");
    let root = tree();
    let at = "2026-12-21T19:00:00Z";
    crate::store::record::append(root.path(), reading_event("Grok", &rs[0], at)).unwrap();
    let now = at.parse().unwrap();
    let usage = crate::store::readings(root.path(), now);
    assert_eq!(usage["Grok"].balance(), "96.6%");
}

#[test]
fn a_usage_probe_gets_longer_than_a_version_call() {
    struct Limits(Vec<(String, u64)>);
    impl Runner for Limits {
        fn output(&mut self, _: &Path, args: &[&str], limit: Duration) -> Option<String> {
            self.0.push((args.join(" "), limit.as_secs()));
            None
        }
    }
    let t = tree();
    touch(&t.path().join(exe("grok")));
    let mut r = Limits(Vec::new());
    survey(CLIS, &[t.path().to_owned()], &mut r, "2026-12-21T10:00:00Z");
    let asked = [("--version".into(), 5), ("usage --json".into(), 20)];
    assert_eq!(r.0, asked);
}

#[test]
fn a_slow_scan_holds_up_nobody() {
    let mut s = Scanner::new(PathBuf::from("unused"));
    let t0 = std::time::Instant::now();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let (tell, done) = std::sync::mpsc::channel();
    // This scan ends only after `start` has returned to its caller.
    assert!(s.start(t0, false, move || {
        let _ = wait.recv_timeout(Duration::from_secs(10));
        let _ = tell.send(std::thread::current().id());
    }));
    assert!(!s.due(t0 + EVERY, true), "one at a time");
    go.send(()).unwrap();
    assert_ne!(done.recv().unwrap(), std::thread::current().id());
}

#[test]
fn survey_records_grok_usage() {
    let t = tree();
    touch(&t.path().join(exe("grok")));
    let mut r = Canned(BTreeMap::from([
        ("grok --version".into(), "grok 1.2.3".into()),
        (
            "grok usage --json".into(),
            r#"{"status":"ok","period":"weekly","usedPercent":40,"resetsAt":"2026-12-28T00:00:00Z"}"#.into(),
        ),
    ]));
    let (list, events) = survey(CLIS, &[t.path().to_owned()], &mut r, "2026-12-21T10:00:00Z");
    assert_eq!(list.len(), 1);
    assert!(list[0].probe.contains("1 readings"), "{}", list[0].probe);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["agent"], "Grok");
}

const GROK_40: &str =
    r#"{"status":"ok","period":"weekly","usedPercent":40,"resetsAt":"2026-12-28T00:00:00Z"}"#;

/// Answers with what is set and keeps what it was asked.
#[derive(Default)]
struct Told(BTreeMap<&'static str, String>, Vec<String>);
impl Runner for Told {
    fn output(&mut self, program: &Path, args: &[&str], _: Duration) -> Option<String> {
        let stem = program.file_stem()?.to_str()?;
        self.1.push(format!("{stem} {}", args.join(" ")));
        self.0.get(self.1.last()?.as_str()).cloned()
    }
}

#[test]
fn the_views_search_asks_no_cli_for_its_usage() {
    let (t, root) = (tree(), tree());
    for name in ["grok", "codex"] {
        touch(&t.path().join(exe(name)));
    }
    let dirs = [t.path().to_owned()];
    let mut told = Told::default();
    told.0.insert("grok --version", "grok 2.0.1".into());
    look_up(root.path(), &dirs, &mut told, "2026-12-21T10:00:00Z").unwrap();
    assert_eq!(told.1, ["codex --version", "grok --version"]);
    let said = || {
        let rows = load(root.path()).into_iter();
        rows.map(|i| (i.cli, i.probe)).collect::<Vec<_>>()
    };
    let none = ("codex".to_owned(), "installed, no probe".to_owned());
    assert_eq!(
        said(),
        [none.clone(), ("grok".into(), "not asked yet".into())]
    );
    assert!(!crate::store::records_file(root.path()).exists());
    // What the last question brought stands until the next one.
    told.0.insert("grok usage --json", GROK_40.into());
    let at = || "2026-12-21T11:00:00Z".to_owned();
    assert_eq!(
        ask_with(root.path(), "grok", &dirs, &mut told, at),
        Asked::Read
    );
    look_up(root.path(), &dirs, &mut told, "2026-12-21T12:00:00Z").unwrap();
    let probed = "probed 2026-12-21T11:00:00Z (1 readings)".to_owned();
    assert_eq!(said(), [none, ("grok".into(), probed)]);
    assert_eq!(known_version(root.path(), "grok").as_deref(), Some("2.0.1"));
}

#[test]
fn one_cli_is_asked_alone_and_its_answer_recorded() {
    let (t, root) = (tree(), tree());
    let dirs = [t.path().to_owned()];
    let at = || "2026-12-21T10:00:00Z".to_owned();
    let mut told = Told::default();
    let ask = |name: &str, told: &mut Told| ask_with(root.path(), name, &dirs, told, at);
    assert_eq!(ask("grok", &mut told), Asked::Absent, "not installed");
    for name in ["grok", "agy", "codex"] {
        touch(&t.path().join(exe(name)));
    }
    assert_eq!(
        ask("codex", &mut told),
        Asked::Absent,
        "has no such command"
    );
    assert!(told.1.is_empty() && load(root.path()).is_empty());
    assert_eq!(ask("grok", &mut told), Asked::Failed, "no answer");
    told.0.insert("grok usage --json", "not yet".into());
    assert_eq!(ask("grok", &mut told), Asked::Failed, "no figures");
    told.0.insert("grok usage --json", GROK_40.into());
    assert_eq!(ask("grok", &mut told), Asked::Read);
    assert_eq!(told.1, ["grok usage --json"; 3]);
    let usage = crate::store::readings(root.path(), at().parse().unwrap());
    assert_eq!(usage["Grok"].balance(), "60%");
    assert_eq!(load(root.path()).len(), 1);
}

#[test]
fn scans_on_start_every_ten_minutes_and_on_demand() {
    let s = Scanner::new(PathBuf::from("unused"));
    let t0 = std::time::Instant::now();
    assert!(s.due(t0, false), "on start");
    let s = Scanner {
        last: Some(t0),
        ..Scanner::new(PathBuf::from("unused"))
    };
    assert!(!s.due(t0 + Duration::from_secs(60), false));
    assert!(s.due(t0 + Duration::from_secs(60), true), "on a key");
    assert!(s.due(t0 + EVERY, false), "every ten minutes");
    s.busy.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(!s.due(t0 + EVERY, true), "one at a time");
}

/// Opt-in: scan this machine for real (runs `--version`).
#[test]
#[ignore]
fn integration_real_scan() {
    if std::env::var_os("AEON_INTEGRATION").as_deref() != Some("1".as_ref()) {
        return;
    }
    let root = tree();
    let lines = run_scan(root.path()).unwrap();
    eprintln!("{}", lines.join("\n"));
}

#[test]
fn folders_of_the_settings_are_looked_in_after_the_path() {
    let home = crate::scratch::test_dir("discover-settings");
    let _trial = crate::settings::tests::trial(&home, "[providers]\nfolders = ~/tools");
    assert_eq!(own_dirs().last(), Some(&home.join("tools")));
}
