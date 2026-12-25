// SPDX-License-Identifier: BSD-3-Clause
//! The times of a job: made-up sessions, processes and runs; nothing is
//! started and no real state is read.
use super::super::{
    Snapshot, Time,
    hosted::Sessions,
    runs::{self, Lines, Run},
    tests::empty_snapshot,
};
use super::*;
use crate::{
    instances::LiveRow,
    run::{
        acts::Standing,
        condition::{Living, Member},
    },
    sessions::{
        claude_live::{Live, Subagent},
        turn::{Clock, Turn},
    },
};

fn at(time: &str) -> Time {
    format!("2026-12-17T{time}Z").parse().unwrap()
}

/// A turn from `began`, read up to `last`; `ended` there or still open.
fn turn(began: &str, last: &str, ended: bool) -> Clock {
    let mut clock = Clock::default();
    clock.begin(Some(at(began)));
    clock.seen(Some(at(last)));
    if ended {
        clock.end(Some(at(last)), None);
    }
    clock
}

fn live(pid: u32, agent: &str) -> LiveRow {
    LiveRow {
        pid,
        agent: agent.into(),
        model: None,
        effort: None,
        task: None,
        start: "2026-12-17T11:00:00Z".into(),
        cwd: None,
    }
}

/// A Claude session, pid 7, begun an hour before the look at 12:00.
fn session(turns: Option<Clock>) -> Snapshot {
    let mut s = empty_snapshot();
    s.size = (120, 60);
    s.live = vec![live(7, "Claude")];
    s.sessions = Sessions {
        claude: vec![Live {
            pid: 7,
            status: Some("busy".into()),
            turns,
            agents: vec![Subagent {
                id: "x1".into(),
                depth: 1,
                began: Some(at("11:30:00")),
                wrote: at("11:59:00"),
                turns: Some(turn("11:30:00", "11:50:00", false)),
                ..Subagent::default()
            }],
            ..Live::default()
        }],
        ..Sessions::default()
    };
    s
}

fn job(s: &Snapshot, id: &str) -> Run {
    let jobs = all(s);
    jobs.into_iter().find(|j| j.id == id).expect("the job")
}

fn times(s: &Snapshot, id: &str) -> (Option<i64>, Option<i64>) {
    let job = job(s, id);
    (job.worked.map(|w| w / 60), job.elapsed.map(|t| t / 60))
}

#[test]
fn a_frozen_agents_time_worked_stands_still_while_its_whole_time_goes_on() {
    // Its turn began at 11:10, and its newest record is of 11:40.
    let mut s = session(Some(turn("11:10:00", "11:40:00", false)));
    assert_eq!(times(&s, "7"), (Some(50), Some(60)));
    assert_eq!(times(&s, "7/x1"), (Some(30), Some(30)));
    let frozen = Standing {
        frozen: true,
        ..Standing::default()
    };
    s.standing.insert(7, frozen);
    // What its process did not write, it did not work: and the agent in
    // it is as frozen as its session.
    assert_eq!(times(&s, "7"), (Some(30), Some(60)));
    assert_eq!(times(&s, "7/x1"), (Some(20), Some(30)));
    s.now += chrono::Duration::minutes(25);
    assert_eq!(times(&s, "7"), (Some(30), Some(85)));
    assert_eq!(times(&s, "7/x1"), (Some(20), Some(55)));
    // Its row has the real time, and not the time worked.
    let row = runs::row(&job(&s, "7"), &Lines::new(), 2, 100).0;
    assert!(row[0].ends_with("frozen  1h25m"), "{row:?}");
    // It goes on: the turn is open, so the time counts again.
    s.standing.clear();
    assert_eq!(times(&s, "7").0, Some(75));
    // A session that says it is idle was broken off in its turn: it stands
    // at its newest record as well.
    s.sessions.claude[0].status = Some("idle".into());
    assert_eq!(times(&s, "7"), (Some(30), Some(85)));
}

#[test]
fn a_paused_run_of_aeon_run_has_its_time_without_the_pause() {
    let mut s = empty_snapshot();
    s.live = vec![live(301, "Codex")];
    let run = |paused: u64| Living {
        run: "r1".into(),
        wrapper: 300,
        members: vec![Member::outside(301, 1, "codex.exe", None)],
        paused_ms: paused * 60_000,
        cpu_ms: Some(95_000),
        ..Living::default()
    };
    // No session tells of its turns: the run's own log does.
    s.living = vec![run(0)];
    assert_eq!(times(&s, "301"), (Some(60), Some(60)));
    s.living = vec![run(20)];
    assert_eq!(times(&s, "301"), (Some(40), Some(60)));
    // The pause goes on with the clock: the time worked stands.
    s.now += chrono::Duration::minutes(15);
    s.living = vec![run(35)];
    assert_eq!(times(&s, "301"), (Some(40), Some(75)));
    assert_eq!(job(&s, "301").cpu_ms, Some(95_000));
    // Without a run and without a session nothing tells: no guess.
    s.living.clear();
    assert_eq!(times(&s, "301"), (None, Some(75)));
    let job = job(&s, "301");
    let row = runs::row(&job, &Lines::new(), 2, 100).0;
    assert!(row[0].ends_with("reported  1h15m"), "{row:?}");
    // No process tree was sampled and no run tells: its CPU time is `-`.
    assert_eq!(
        runs::times(&job),
        "Real time 1h15m  CPU time -  worked -  rested -"
    );
}

/// The session's process with three more below it, by when each began.
fn tree(s: &mut Snapshot, children: &[(u32, &str)]) {
    let mut sample = crate::Snapshot {
        process_ticks_per_second: 100,
        ..Default::default()
    };
    let root = crate::ProcessSample {
        parent: Some(1),
        start: 10,
        entry: Some(crate::Entry::Native(crate::Agent::ClaudeCode)),
        cpu: Some(crate::CpuTicks {
            user: 300,
            system: 20,
        }),
        waited: Some(80),
        ..Default::default()
    };
    sample.processes.insert(7, root);
    s.ages.insert(7, 3600);
    for (pid, began) in children {
        let child = crate::ProcessSample {
            parent: Some(7),
            start: 20,
            cpu: Some(crate::CpuTicks {
                user: 50,
                system: 0,
            }),
            ..Default::default()
        };
        sample.processes.insert(*pid, child);
        s.ages.insert(*pid, (s.now - at(began)).num_seconds());
    }
    s.agents = Some(crate::Reducer::default().reduce(sample));
}

#[test]
fn an_agent_that_waits_for_a_command_it_started_rests_and_its_state_says_so() {
    // Its last turn went from 11:10 to 11:40.
    let mut s = session(Some(turn("11:10:00", "11:40:00", true)));
    // A helper from before the turn, and one that began after its end.
    tree(&mut s, &[(70, "11:00:30"), (71, "11:45:00")]);
    let rests = job(&s, "7");
    assert_eq!((rests.state.as_str(), rests.waits), ("busy", false));
    assert_eq!(times(&s, "7"), (Some(30), Some(60)));
    // A command it started in that turn still runs.
    tree(&mut s, &[(70, "11:00:30"), (72, "11:25:00")]);
    let waits = job(&s, "7");
    assert_eq!((waits.state.as_str(), waits.waits), (WAITING, true));
    assert_eq!(times(&s, "7"), (Some(30), Some(60)));
    let facts = runs::facts(&waits, &Lines::new()).join("\n");
    assert!(
        facts.contains("Real time 1h00m  CPU time 5s  worked 30m00s  rested 30m00s"),
        "{facts}"
    );
    assert!(facts.contains("Waits for a command it started"), "{facts}");
    // In an open turn the same command is part of its work.
    s.sessions.claude[0].turns = Some(turn("11:10:00", "11:40:00", false));
    let works = job(&s, "7");
    assert_eq!((works.state.as_str(), works.waits), ("busy", false));
}

#[test]
fn processor_time_is_of_a_jobs_own_processes_and_none_inside_another() {
    let mut s = session(None);
    tree(&mut s, &[(70, "11:00:30")]);
    // 320 ticks of its own, 80 of children that ended, 50 of the one that
    // runs, at 100 ticks a second.
    assert_eq!(job(&s, "7").cpu_ms, Some(4500));
    let inside = job(&s, "7/x1");
    assert_eq!(inside.cpu_ms, None);
    assert!(runs::times(&inside).contains("CPU time -  "));
    assert!(runs::times(&job(&s, "7")).contains("CPU time 4s  "));
    // A log read from its tail tells no time worked.
    assert_eq!(times(&s, "7"), (None, Some(60)));
}

#[test]
fn a_row_shows_the_real_time_and_not_the_time_worked() {
    let run = |worked: Option<i64>, total: Option<i64>| Run {
        turn: Some(Turn::Chat),
        model: Some("m".into()),
        state: "busy".into(),
        began: Some(at("10:00:00")),
        worked,
        elapsed: total,
        cpu_ms: Some(12 * 60_000),
        ..Run::default()
    };
    let shown = |run: &Run| runs::row(run, &Lines::new(), 2, 80).0;
    let both = run(Some(47 * 60 + 12), Some(85 * 60));
    assert_eq!(shown(&both), ["  CHAT  busy  1h25m"]);
    assert_eq!(shown(&run(None, Some(85 * 60))), ["  CHAT  busy  1h25m"]);
    assert_eq!(shown(&run(Some(40), Some(59))), ["  CHAT  busy  59s"]);
    assert_eq!(shown(&run(None, None)), ["  CHAT  busy"]);
    // The rest is in its details, each time with its name.
    assert_eq!(
        runs::times(&both),
        "Real time 1h25m  CPU time 12m  worked 47m12s  rested 37m48s"
    );
    // A conversation in an app tells when it last changed, and no more.
    let chat = Run {
        began: None,
        cpu_ms: None,
        ..run(None, Some(59))
    };
    assert_eq!(shown(&chat), ["  CHAT  busy  changed 59s ago"]);
    assert_eq!(
        runs::times(&chat),
        "Real time -  CPU time -  worked -  rested -"
    );
}
