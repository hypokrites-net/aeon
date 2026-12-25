// SPDX-License-Identifier: BSD-3-Clause
//! What the CLIs' own metadata adds to the OS's processes: true
//! start times, the model a Claude session really uses, the subagents inside
//! it, and the sessions a Codex app server hosts.
use super::{
    Time,
    origin::{self, Origin},
    runs::Run,
    worker::Worker,
};
use crate::{
    Frame,
    instances::LiveRow,
    sessions::{
        claude_live::{self, Live, Process},
        codex_live::{self, Cli, Hosted},
        grok_bot::{self, Chat},
        turn::Turn,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

/// A Grok Bot conversation is busy while its transcript changed this
/// recently: the app writes it within seconds of every message.
const BUSY_S: i64 = 60;
/// What a conversation does while a command it started runs.
const RUNS: Turn = Turn::Work("a command it started runs");

type Since = (Option<Time>, Time);

/// Reads both homes; one per view, so unchanged files are not read again.
pub(super) struct Readers {
    claude: Option<claude_live::Reader>,
    codex: Option<codex_live::Reader>,
    /// Asked with the app's start and the time now.
    grok: Option<Worker<Since, Vec<Chat>>>,
}

/// One refresh's answer.
#[derive(Default)]
pub(super) struct Sessions {
    pub claude: Vec<Live>,
    /// The app server's pid and an open session it hosts.
    pub codex: Vec<(u32, Hosted)>,
    /// A Codex CLI's pid and its own session.
    pub cli: Vec<(u32, Hosted)>,
    /// The Grok Bot app's pid and an open conversation.
    pub grok: Vec<(u32, Chat)>,
}

/// The app runs a command for a conversation. Which one it does not say: the
/// one that changed last, where the person has just allowed it.
fn at_work(chats: &mut [Chat]) {
    if let Some(c) = chats.iter_mut().max_by_key(|c| c.wrote) {
        c.turn = Some(RUNS);
    }
}

/// The pid of the running Grok Bot app. Its helpers are trees of their own.
fn grok_app(frame: &Frame) -> Option<u32> {
    let mut trees = frame.trees.iter();
    let app = trees.find(|(id, (agent, tree))| {
        *agent == crate::Agent::Grok
            && super::procs::app_tree(tree, **id)
            && !tree
                .processes
                .iter()
                .any(|m| m.id == **id && super::procs::helps(m))
    });
    app.map(|(id, _)| id.pid)
}

impl Readers {
    pub fn new() -> Self {
        Self {
            claude: crate::sessions::Claude::home()
                .ok()
                .map(claude_live::Reader::new),
            codex: crate::sessions::Codex::home()
                .ok()
                .map(|h| codex_live::Reader::new(&h)),
            grok: grok_bot::Reader::new().and_then(|mut r| {
                Worker::new("aeon-grok-bot", move |(began, now)| r.read(began, now))
            }),
        }
    }

    /// `clis` are the Codex CLIs whose arguments do not say everything,
    /// `commands` the desktop apps with a command running, and `wait` how
    /// long the Grok Bot reader may take.
    pub fn read(
        &mut self,
        frame: &Frame,
        began: &BTreeMap<u32, Time>,
        clis: &[Cli],
        commands: &BTreeSet<u32>,
        now: Time,
        wait: Duration,
    ) -> Sessions {
        let live: BTreeMap<u32, Process> = frame
            .trees
            .values()
            .flat_map(|(_, t)| &t.processes)
            .map(|m| {
                let (start, began) = (m.id.start, began.get(&m.id.pid).copied());
                (m.id.pid, Process { start, began })
            })
            .collect();
        let server = frame
            .trees
            .values()
            .flat_map(|(_, t)| &t.processes)
            .find(|m| {
                m.command.as_ref().is_some_and(|c| {
                    crate::desktop_app(&c.image, &c.argv)
                        && c.argv.iter().any(|a| a == "app-server")
                })
            })
            .map(|m| m.id.pid);
        let (codex, cli) = match &mut self.codex {
            Some(r) if server.is_some() || !clis.is_empty() => {
                r.sessions(server.map(|pid| began.get(&pid).copied()), clis, now)
            }
            _ => Default::default(),
        };
        let grok = match (&mut self.grok, grok_app(frame)) {
            (Some(w), Some(pid)) => {
                w.ask((began.get(&pid).copied(), now), wait);
                let mut chats = w.answer();
                if commands.contains(&pid) {
                    at_work(&mut chats);
                }
                chats.into_iter().map(|c| (pid, c)).collect()
            }
            (Some(w), None) => {
                w.clear();
                Vec::new()
            }
            _ => Vec::new(),
        };
        Sessions {
            grok,
            claude: self
                .claude
                .as_mut()
                .map(|r| r.read(&live, now))
                .unwrap_or_default(),
            codex: server
                .map(|pid| codex.into_iter().map(|h| (pid, h)).collect())
                .unwrap_or_default(),
            cli,
        }
    }
}

/// A Windows creation time (100 ns since 1601) as a time.
#[cfg(any(not(target_os = "linux"), test))]
pub(super) fn filetime(start: u64) -> Option<Time> {
    let us = i64::try_from(start / 10).ok()? - 11_644_473_600_000_000;
    Time::from_timestamp_micros(us)
}

/// A Linux start (`hz` ticks after boot) as a time.
#[cfg(any(target_os = "linux", test))]
pub(super) fn ticks(start: u64, hz: u64, boot: Time) -> Option<Time> {
    let ms = u128::from(start) * 1000 / u128::from(hz.max(1));
    boot.checked_add_signed(chrono::Duration::milliseconds(i64::try_from(ms).ok()?))
}

/// When each sampled process of the frame started, by the OS.
pub(super) fn began(frame: &Frame, _hz: u64) -> BTreeMap<u32, Time> {
    #[cfg(target_os = "linux")]
    let at = {
        use std::sync::OnceLock;
        static BOOT: OnceLock<Option<Time>> = OnceLock::new();
        let boot = *BOOT.get_or_init(|| {
            let stat = std::fs::read_to_string("/proc/stat").ok()?;
            let secs = stat.lines().find_map(|l| l.strip_prefix("btime "))?;
            Time::from_timestamp(secs.trim().parse().ok()?, 0)
        });
        move |start| ticks(start, _hz, boot?)
    };
    #[cfg(not(target_os = "linux"))]
    let at = filetime;
    frame
        .trees
        .values()
        .flat_map(|(_, t)| &t.processes)
        .filter_map(|m| Some((m.id.pid, at(m.id.start)?)))
        .collect()
}

/// The Codex CLIs whose own session is worth finding: their arguments leave
/// out the model, or do not say that they are a dispatched task.
pub(super) fn clis(
    rows: &[LiveRow],
    frame: &Frame,
    began: &BTreeMap<u32, Time>,
    origins: &BTreeMap<u32, Origin>,
) -> Vec<Cli> {
    let codex = |m: &&crate::Member| {
        m.entry == Some(crate::Entry::Native(crate::Agent::Codex)) && !super::procs::desktop(m)
    };
    let members = frame.trees.values().flat_map(|(_, t)| &t.processes);
    members
        .filter(codex)
        .filter(|m| {
            let row = rows.iter().find(|r| r.pid == m.id.pid);
            let task = origins
                .get(&m.id.pid)
                .is_some_and(|o| o.word == origin::TASK);
            !task || row.is_none_or(|r| r.model.is_none())
        })
        .filter_map(|m| {
            Some(Cli {
                pid: m.id.pid,
                cwd: m.command.as_ref()?.cwd.clone()?,
                began: *began.get(&m.id.pid)?,
            })
        })
        .collect()
}

/// Correct the store's live rows: a row starts when its process did, not
/// when the observer first saw it, and a session's model and effort are the
/// newest it used, not its command line's.
pub(super) fn enrich(rows: &mut [LiveRow], began: &BTreeMap<u32, Time>, sessions: &Sessions) {
    for row in rows {
        if let Some(t) = began.get(&row.pid) {
            row.start = crate::clock::seconds(*t);
        }
        if let Some((_, h)) = sessions.cli.iter().find(|(pid, _)| *pid == row.pid)
            && h.model.is_some()
        {
            row.model.clone_from(&h.model);
            row.effort.clone_from(&h.effort);
        }
        let Some(s) = sessions.claude.iter().find(|s| s.pid == row.pid) else {
            continue;
        };
        if s.model.is_some() {
            row.model.clone_from(&s.model);
            row.effort.clone_from(&s.effort);
        }
        if row.task.is_none() {
            row.task = s.name.as_deref().and_then(crate::task_id);
        }
    }
}

/// Complete the sessions' rows and put each session's agents beneath it.
pub(super) fn nest(runs: Vec<Run>, sessions: &Sessions, now: Time) -> Vec<Run> {
    let mut out = Vec::new();
    for mut run in runs {
        let pid = run.pid().unwrap_or_default();
        if let Some((_, h)) = sessions.cli.iter().find(|(p, _)| *p == pid) {
            run.turn = h.turn;
            run.turns = h.turns;
        }
        let Some(s) = sessions.claude.iter().find(|s| s.pid == pid) else {
            out.push(run);
            continue;
        };
        if let Some(status) = &s.status {
            run.state = super::label(status, 16);
        }
        run.title.clone_from(&s.name);
        run.tokens = s.tokens;
        run.turns = s.turns;
        run.turn = match s.agents.is_empty() {
            true => s.turn,
            false => Some(Turn::Work("a background agent works in it")),
        };
        let agent = run.who.split('·').next().unwrap_or("Claude").to_owned();
        if run.model.is_none() && s.model.is_some() {
            let (model, effort) = (s.model.as_deref(), s.effort.as_deref());
            run.who = super::feed::name(&agent, model, effort);
            run.model = super::feed::pair(&agent, model, effort);
        }
        let (host, provider, who) = (run.id.clone(), run.provider.clone(), run.who.clone());
        out.push(run);
        for a in &s.agents {
            let (model, effort) = (a.model.as_deref(), a.effort.as_deref());
            let own = super::feed::name(&agent, model, effort);
            let first = a.description.as_deref().and_then(crate::task_id);
            // Handed another one, or written to about others: its title is
            // then of what it started with.
            let started = match &a.task {
                Some(now) => first.as_ref() != Some(now),
                None => !a.others.is_empty() && !first.iter().any(|id| a.others.contains(id)),
            };
            out.push(Run {
                id: format!("{host}/{}", a.id),
                depth: a.depth,
                began: a.began,
                other_model: super::feed::short(model, effort).filter(|_| own != who),
                who: own,
                provider: provider.clone(),
                handed: a.task.is_some(),
                started,
                task: a.task.clone().or(first),
                title: a.description.clone(),
                origin: Some(Origin::new(origin::AGENT, format!("inside session {pid}"))),
                state: super::feed::watchdog((now - a.wrote).num_seconds().max(0)).into(),
                elapsed: a.began.map(|t| (now - t).num_seconds()),
                tokens: a.tokens,
                turns: a.turns,
                ..Run::default()
            });
        }
    }
    for (pid, h) in &sessions.codex {
        // A thread another open one started stands beneath it.
        let started = |id: &String| sessions.codex.iter().any(|(_, o)| o.id == *id);
        if h.parent.as_ref().is_some_and(started) {
            continue;
        }
        let mut run = codex(*pid, h, now);
        let threads: Vec<_> = sessions
            .codex
            .iter()
            .filter(|(_, t)| t.parent.as_ref() == Some(&h.id))
            .collect();
        if !threads.is_empty() {
            run.turn = Some(Turn::Work("a background agent works in it"));
        }
        let who = run.who.clone();
        out.push(run);
        for (_, t) in threads {
            let run = codex(*pid, t, now);
            let short = super::feed::short(t.model.as_deref(), t.effort.as_deref());
            let evidence = format!("started by thread {}", super::label(&h.id, 40));
            out.push(Run {
                depth: 1,
                other_model: short.filter(|_| run.who != who),
                origin: Some(Origin::new(origin::AGENT, evidence)),
                ..run
            });
        }
    }
    out.extend(sessions.grok.iter().map(|(pid, c)| grok(*pid, c, now)));
    out
}

/// A conversation open in the Grok Bot app.
fn grok(pid: u32, c: &Chat, now: Time) -> Run {
    let quiet = (now - c.wrote).num_seconds().max(0);
    let provider = super::feed::process_title(crate::Agent::Grok);
    let evidence = format!("the Grok Bot app, pid {pid}");
    Run {
        id: format!("{pid}/{}", c.id),
        who: super::feed::name("Grok", None, None),
        provider: provider.unwrap_or_default().into(),
        task: c.name.as_deref().and_then(crate::task_id),
        title: Some(c.name.clone().unwrap_or_else(|| "Grok Bot".into())),
        origin: Some(Origin::new(origin::APP, evidence)),
        turn: c.turn,
        state: if quiet < BUSY_S || c.turn == Some(RUNS) {
            "busy"
        } else {
            "idle"
        }
        .into(),
        elapsed: Some(quiet),
        ..Run::default()
    }
}

/// A session the Codex app's server hosts.
fn codex(pid: u32, h: &Hosted, now: Time) -> Run {
    let (model, effort) = (h.model.as_deref(), h.effort.as_deref());
    let folder = h.cwd.as_deref().map(crate::words::folder_name);
    let provider = super::feed::process_title(crate::Agent::Codex);
    let evidence = format!("the Codex app's server, pid {pid}");
    Run {
        id: format!("{pid}/{}", h.id),
        began: h.began,
        who: super::feed::name("Codex", model, effort),
        provider: provider.unwrap_or_default().into(),
        model: super::feed::pair("Codex", model, effort),
        task: folder.and_then(crate::task_id),
        origin: Some(Origin::new(origin::APP, evidence)),
        turn: h.turn,
        state: super::feed::watchdog((now - h.wrote).num_seconds().max(0)).into(),
        elapsed: h.began.map(|t| (now - t).num_seconds()),
        turns: h.turns,
        worktree: h.cwd.as_deref().map(Into::into),
        ..Run::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pid: u32, agent: &str, model: Option<&str>) -> LiveRow {
        LiveRow {
            pid,
            agent: agent.into(),
            model: model.map(Into::into),
            effort: None,
            task: None,
            // When the observer started, not the process.
            start: "2026-12-17T11:59:23Z".into(),
            cwd: None,
        }
    }

    fn at(s: &str) -> Time {
        s.parse().unwrap()
    }

    fn agent(id: &str, depth: usize, description: &str, model: &str) -> claude_live::Subagent {
        claude_live::Subagent {
            log: None,
            id: id.into(),
            depth,
            description: Some(description.into()),
            model: Some(model.into()),
            effort: Some("high".into()),
            began: Some(at("2026-12-17T11:30:00Z")),
            wrote: at("2026-12-17T11:59:58Z"),
            tokens: Some((120, 34)),
            turns: None,
            task: None,
            others: Vec::new(),
        }
    }

    fn hosted(id: &str, cwd: &str, turn: Option<Turn>) -> Hosted {
        Hosted {
            log: None,
            id: id.into(),
            model: Some("gpt-x".into()),
            effort: Some("low".into()),
            cwd: Some(cwd.into()),
            began: Some(at("2026-12-17T11:50:00Z")),
            wrote: at("2026-12-17T12:00:00Z"),
            parent: None,
            turn,
            turns: None,
            desktop: true,
            running: true,
        }
    }

    /// The table's rows, second lines included.
    fn shown(s: &super::super::Snapshot) -> Vec<String> {
        let rows = super::super::jobs::rows(s);
        rows.into_iter()
            .flat_map(|r| r.lines.into_iter().chain(r.more))
            .map(|l| super::super::tests::flat(&l, super::super::jobs::marks(s)))
            .collect()
    }

    /// A view of these live rows and sessions; `recorded` names agents.
    fn view(live: Vec<LiveRow>, sessions: Sessions) -> super::super::Snapshot {
        let mut s = super::super::tests::empty_snapshot();
        s.size = (120, 60);
        s.live = live;
        s.recorded = [("Claude", "claude"), ("Codex", "codex"), ("Grok", "grok")]
            .map(|(name, client)| crate::instances::AgentRow {
                name: name.into(),
                client: client.into(),
                host: "subscription".into(),
                first_seen: "2026-12-17T09:00:00Z".into(),
                last_seen: "2026-12-17T11:00:00Z".into(),
            })
            .into();
        s.sessions = sessions;
        s
    }

    #[test]
    fn a_sessions_agents_stand_under_it_with_their_own_model() {
        let sessions = Sessions {
            claude: vec![Live {
                pid: 7,
                name: Some("Example planning".into()),
                status: Some("busy".into()),
                model: Some("claude-model-b".into()),
                effort: Some("medium".into()),
                agents: vec![
                    agent("x1", 1, "Coder: T77001a parser", "claude-model-c"),
                    agent("x2", 2, "Coder: merge example 0.2", "claude-model-c"),
                ],
                ..Live::default()
            }],
            ..Sessions::default()
        };
        let mut live = vec![row(7, "Claude", Some("model-a")), row(8, "Grok", None)];
        let began = BTreeMap::from([(7, at("2026-12-17T09:00:00Z"))]);
        enrich(&mut live, &began, &sessions);
        assert_eq!(live[0].start, "2026-12-17T09:00:00Z");
        assert_eq!(live[0].model.as_deref(), Some("claude-model-b"));
        let mut s = view(live, sessions);
        // model-idle was recorded and does not run: no row. model-c runs
        // only inside the session, so its own rows name it.
        assert_eq!(
            shown(&s),
            [
                "Claude (Anthropic)     unknown  unknown",
                "  Claude·claude-model-b·medium",
                r#"    TASK  "Example planning"  busy  3h00m"#,
                r#"      T77001a  "Coder: parser"  model-c·high  agent  running  30m00s"#,
                "        tokens 120:34",
                r#"        TASK  "Coder: merge example 0.2"  model-c·high  agent  running  30m00s"#,
                "          tokens 120:34",
                "Codex (OpenAI)         unknown  unknown",
                "  last seen 1h00m ago",
                "Gemini-AG (Google)     unknown  unknown",
                "Grok (xAI)             unknown  unknown",
                "  -  Grok·model not reported  37s",
                "OpenRouter             unknown        -",
            ]
        );
        // The session ends: its model row, its row and its agents go.
        s.live.remove(0);
        s.sessions = Sessions::default();
        assert_eq!(
            shown(&s)[..2],
            [
                "Claude (Anthropic)     unknown  unknown",
                "  last seen 1h00m ago"
            ]
        );
    }

    #[test]
    fn an_agent_that_took_on_another_task_shows_that_one() {
        let row_of = |task: Option<&str>, others: &[&str]| {
            let mut a = agent("x1", 1, "Coder: T77001 parser", "claude-model-c");
            a.task = task.map(Into::into);
            a.others = others.iter().map(|s| s.to_string()).collect();
            let sessions = Sessions {
                claude: vec![Live {
                    pid: 7,
                    agents: vec![a],
                    ..Live::default()
                }],
                ..Sessions::default()
            };
            let s = view(vec![row(7, "Claude", Some("model-a"))], sessions);
            let mut rows = shown(&s).into_iter();
            let line = rows.find(|l| l.contains("parser")).unwrap();
            line.split("  model-c").next().unwrap().trim().to_owned()
        };
        assert_eq!(row_of(None, &[]), r#"T77001  "Coder: parser""#);
        assert_eq!(row_of(None, &["T77001"]), r#"T77001  "Coder: parser""#);
        assert_eq!(row_of(Some("T77001"), &[]), r#"T77001  "Coder: parser""#);
        assert_eq!(
            row_of(Some("T77002"), &["T77003"]),
            r#"T77002  started as  "Coder: T77001 parser""#
        );
        // Its own task beside another one: still at that.
        assert_eq!(
            row_of(None, &["T77002", "T77001"]),
            r#"T77001  "Coder: parser""#
        );
        assert_eq!(
            row_of(None, &["T77002"]),
            r#"started as  T77001  "Coder: parser""#
        );
    }

    #[test]
    fn jobs_without_our_conventions_are_full_rows() {
        // A Codex CLI a person started, a session of the Codex app with a
        // thread it started, one that only talks, and a Claude session.
        let mut cli = row(5, "Codex", None);
        cli.cwd = Some("C:\\work\\my-website\\".into());
        let mut claude = row(7, "Claude", Some("model-b"));
        claude.effort = Some("low".into());
        claude.cwd = Some("C:\\work\\my-website".into());
        let thread = Hosted {
            parent: Some("h1".into()),
            model: Some("gpt-y".into()),
            ..hosted("h3", "/w/shop", None)
        };
        let sessions = Sessions {
            claude: vec![Live {
                pid: 7,
                turn: Some(Turn::Chat),
                ..Live::default()
            }],
            codex: vec![
                (9, hosted("h1", "/w/shop", Some(Turn::Chat))),
                (9, hosted("h2", "/w/ideas", Some(Turn::Chat))),
                (9, thread),
            ],
            cli: vec![(5, hosted("c1", "/", Some(Turn::Work("changed a file"))))],
            grok: Vec::new(),
        };
        let mut live = vec![cli, claude];
        enrich(&mut live, &BTreeMap::new(), &sessions);
        let mut s = view(live, sessions);
        s.origins = BTreeMap::from([
            (5, Origin::new(origin::TERMINAL, "pwsh.exe pid 4")),
            (7, Origin::new(origin::APP, "Claude.exe pid 6")),
        ]);
        let change = super::super::runs::Change {
            added: 3,
            removed: 1,
            jobs: 2,
        };
        for path in ["C:\\work\\my-website\\", "C:\\work\\my-website"] {
            s.run_lines.insert(path.into(), Some(change));
        }
        let rows = shown(&s);
        assert_eq!(
            rows[..12],
            [
                "Claude (Anthropic)     unknown  unknown",
                "  Claude·model-b·low",
                r#"    CHAT  "my-website"  app  37s"#,
                "      lines +3/-1 shared by 2 jobs",
                "Codex (OpenAI)         unknown  unknown",
                "  Codex·gpt-x·low",
                r#"    TASK  "my-website"  terminal  37s"#,
                "      lines +3/-1 shared by 2 jobs",
                r#"    TASK  "shop"  app  running  10m00s"#,
                r#"      TASK  "shop"  gpt-y·low  agent  running  10m00s"#,
                r#"    CHAT  "ideas"  app  running  10m00s"#,
                "Gemini-AG (Google)     unknown  unknown",
            ],
            "{rows:#?}"
        );
        let ids: std::collections::BTreeSet<_> = super::super::jobs::all(&s)
            .iter()
            .map(|r| r.id.clone())
            .collect();
        assert_eq!(ids.len(), 5, "each row can be selected");
    }

    #[test]
    fn a_job_is_named_by_what_it_carries_and_judged_by_what_it_did() {
        let kind = |change: &dyn Fn(&mut Run)| {
            let mut run = Run::default();
            change(&mut run);
            run.kind()
        };
        let word = |w| Some(Origin::new(w, ""));
        assert_eq!(kind(&|_| ()).0, "-");
        assert_eq!(kind(&|r| r.turn = Some(Turn::Chat)).0, "CHAT");
        let did = kind(&|r| r.turn = Some(Turn::Work("ran a command")));
        assert_eq!(did, ("TASK".into(), "ran a command".into()));
        // Dispatched, or an agent's: work, whatever its log says.
        assert_eq!(kind(&|r| r.origin = word(origin::TASK)).0, "TASK");
        assert_eq!(kind(&|r| r.origin = word(origin::AGENT)).0, "TASK");
        assert_eq!(kind(&|r| r.origin = word(origin::APP)).0, "-");
        assert_eq!(kind(&|r| r.task = Some("T77001".into())).0, "T77001");
        // An agent at work inside makes the session one.
        let live = Live {
            pid: 7,
            turn: Some(Turn::Chat),
            ..Live::default()
        };
        let of = |agents: Vec<claude_live::Subagent>| {
            let claude = vec![Live {
                agents,
                ..live.clone()
            }];
            let sessions = Sessions {
                claude,
                ..Sessions::default()
            };
            let run = Run {
                id: "7".into(),
                ..Run::default()
            };
            nest(vec![run], &sessions, at("2026-12-17T12:00:00Z"))[0].kind()
        };
        assert_eq!(of(vec![]).0, "CHAT");
        assert_eq!(of(vec![agent("x", 1, "Coder", "m")]).0, "TASK");
        // T####, else the title, else the folder.
        let mut run = Run {
            worktree: Some("/w/shop/".into()),
            ..Run::default()
        };
        assert_eq!(run.name().as_deref(), Some("shop"));
        run.title = Some("Fix the cart".into());
        assert_eq!(run.name().as_deref(), Some("Fix the cart"));
        run.task = Some("T77001".into());
        assert_eq!(run.name().as_deref(), Some("Fix the cart"));
        for (title, name) in [
            ("T77001", None),
            (
                "Claude coder: T77001 the last gate",
                Some("Claude coder: the last gate"),
            ),
            ("Coder: T77001", Some("Coder")),
            ("T77001 parser, T77002 view", Some("parser, T77002 view")),
            ("T77001: parser", Some("parser")),
            ("T77001 \u{2013} parser", Some("parser")),
            ("Fix the cart (T77001)", Some("Fix the cart")),
            // Another task's ID that begins the same stays.
            ("T77001a and T770012", Some("T77001a and T770012")),
        ] {
            run.title = Some(title.into());
            assert_eq!(run.name().as_deref(), name, "{title}");
        }
        // Without a task the title is whole.
        run.task = None;
        run.title = Some("Coder: parser".into());
        assert_eq!(run.name().as_deref(), Some("Coder: parser"));
    }

    /// The Grok Bot app with two helpers beside a CLI at a prompt.
    fn grok_sample(app: bool) -> crate::Snapshot {
        let bot = "C:\\Program Files\\Grok Bot\\Grok Bot.exe";
        let mut rows = vec![(8, 1, "C:\\Users\\u\\.grok\\bin\\grok.exe", "")];
        if app {
            rows.extend([(78, 1, bot, ""), (71, 78, bot, "--type=renderer")]);
            rows.push((72, 78, bot, "--type=gpu-process"));
        }
        let mut sample = crate::Snapshot::default();
        for (pid, parent, image, arg) in rows {
            let process = crate::ProcessSample {
                parent: Some(parent),
                start: if parent == 1 { 50 } else { 60 },
                entry: crate::recognize(image, &[]),
                resident_bytes: Some(100 << 20),
                command: Some(crate::Command {
                    image: image.into(),
                    argv: [arg]
                        .iter()
                        .filter(|a| !a.is_empty())
                        .map(|a| (*a).into())
                        .collect(),
                    ..Default::default()
                }),
                ..Default::default()
            };
            sample.processes.insert(pid, process);
        }
        sample
    }

    fn grok_frame(app: bool) -> Frame {
        crate::Reducer::default().reduce(grok_sample(app))
    }

    #[test]
    fn a_command_the_grok_bot_app_runs_is_its_load_and_makes_a_task() {
        let mut sample = grok_sample(true);
        assert!(
            origin::commands(&sample).is_empty(),
            "helpers are no commands"
        );
        // PowerShell below a helper, and a program of the script's own.
        let shell = crate::Command {
            image: "C:\\Windows\\System32\\powershell.exe".into(),
            argv: vec!["-File".into(), "x.ps1".into()],
            ..Default::default()
        };
        for (pid, parent, shell) in [
            (80, 71, Some(shell.clone())),
            (81, 80, None),
            (90, 1, Some(shell)),
        ] {
            let process = crate::ProcessSample {
                parent: Some(parent),
                start: 50 + u64::from(pid),
                resident_bytes: Some(10 << 20),
                shell,
                ..Default::default()
            };
            sample.processes.insert(pid, process);
        }
        assert_eq!(origin::commands(&sample), BTreeSet::from([78]));
        // A child older than its parent is another process with a reused pid.
        sample.processes.get_mut(&80).unwrap().start = 1;
        assert!(origin::commands(&sample).is_empty());
        sample.processes.get_mut(&80).unwrap().start = 130;
        let chat = |id: &str, wrote: &str| Chat {
            id: id.into(),
            name: Some(id.into()),
            wrote: at(wrote),
            turn: None,
        };
        let mut chats = vec![
            chat("a", "2026-12-17T11:50:00Z"),
            chat("b", "2026-12-17T11:55:00Z"),
            chat("c", "2026-12-17T11:40:00Z"),
        ];
        at_work(&mut chats);
        let grok = chats.into_iter().map(|c| (78, c)).collect();
        let sessions = Sessions {
            grok,
            ..Sessions::default()
        };
        let mut s = view(Vec::new(), sessions);
        s.agents = Some(crate::Reducer::default().reduce(sample));
        let jobs = super::super::jobs::all(&s);
        let chats = jobs.iter().filter(|j| j.id.starts_with("78/"));
        let got: Vec<_> = chats.map(|j| (j.kind().0, j.state.as_str())).collect();
        let idle = || ("-".to_owned(), "idle");
        assert_eq!(got, [idle(), ("TASK".into(), "busy"), idle()]);
        // Three of the app at 100 MiB and two of the command at 10, under
        // the table's own headings.
        let text = shown(&s).join("\n");
        let app = text.lines().find(|l| l.contains("Grok app"));
        let app: Vec<_> = app.unwrap_or_default().split_whitespace().collect();
        assert_eq!(app.join(" "), "Grok app - 320MiB - - 5", "{text}");
        assert!(!text.contains("powershell"), "{text}");
    }

    #[test]
    fn the_grok_bot_app_is_one_line_and_its_conversations_are_jobs() {
        assert_eq!(grok_app(&grok_frame(false)), None);
        let frame = grok_frame(true);
        assert_eq!(grok_app(&frame), Some(78));
        let chat = |id: &str, name: Option<&str>, wrote: &str, turn| Chat {
            id: id.into(),
            name: name.map(Into::into),
            wrote: at(wrote),
            turn,
        };
        let work = Some(Turn::Work("used a tool"));
        let sessions = Sessions {
            grok: vec![
                (
                    78,
                    chat("a", Some("Trip \"north\""), "2026-12-17T11:59:01Z", work),
                ),
                (78, chat("b", None, "2026-12-17T11:59:00Z", None)),
            ],
            ..Sessions::default()
        };
        let mut s = view(vec![row(8, "Grok", None)], sessions);
        s.agents = Some(frame);
        let rows = shown(&s);
        let rows: Vec<_> = rows
            .iter()
            .skip_while(|l| !l.starts_with("Grok (xAI)"))
            .take_while(|l| !l.starts_with("Claude"))
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect();
        // Four processes in the provider's totals, three of them the app's.
        assert_eq!(
            rows,
            [
                "Grok (xAI) unknown unknown - 400MiB - - 4",
                "Grok app - 300MiB - - 3",
                "- Grok·model not reported 37s",
                r#"TASK "Trip 'north'" Grok·model not reported app busy changed 59s ago"#,
                r#"- "Grok Bot" Grok·model not reported app idle changed 1m ago"#,
            ]
        );
        let jobs = super::super::jobs::all(&s);
        let facts = super::super::runs::facts(&jobs[1], &s.run_lines).join("\n");
        assert!(facts.contains("Kind TASK (used a tool)"), "{facts}");
        assert!(facts.contains("Started as app (the Grok Bot app, pid 78)"));
    }

    #[test]
    fn starts_are_the_operating_systems() {
        let at = |s: &str| s.parse::<Time>().unwrap();
        // 2026-12-17T00:00:00Z as a FILETIME.
        let t = at("2026-12-17T00:00:00Z");
        let raw = (t.timestamp() as u64 + 11_644_473_600) * 10_000_000;
        assert_eq!(filetime(raw), Some(t));
        assert_eq!(filetime(u64::MAX), filetime(u64::MAX)); // no panic
        assert_eq!(ticks(360_050, 100, t), Some(at("2026-12-17T01:00:00.500Z")));
        assert_eq!(ticks(u64::MAX, 1, t), None);
    }
}
