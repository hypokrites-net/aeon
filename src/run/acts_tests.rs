// SPDX-License-Identifier: BSD-3-Clause
//! On a made-up process table: nothing real is frozen, halted or ranked.
use super::*;
use crate::run::condition::{Living, Member, Proc};

type Id = (u32, u64);

#[derive(Default)]
pub(crate) struct Made {
    pub m: Machine,
    living: Option<Living>,
    /// What the run answers to a signal, or why it did not do it.
    answer: Option<Result<&'static str, &'static str>>,
    pub log: Vec<String>,
    pub before: Level,
    pub slowed: Vec<Slowed>,
    /// What the system says to a cap, and to a priority.
    pub no_cap: bool,
    pub no_rank: bool,
    /// Programs that end when asked, and whether any can be asked.
    polite: Vec<u32>,
    deaf: bool,
    /// Started with the next look.
    pub late: Vec<(u32, u32)>,
    denied: Option<u32>,
    waited: Duration,
}

impl Hands for Made {
    fn machine(&mut self) -> io::Result<Machine> {
        let now = self.m.clone();
        if let Some((pid, parent)) = self.late.pop() {
            self.m.procs.insert(pid, proc(parent, 90));
        }
        Ok(now)
    }
    fn hold(&mut self, procs: &[Id], on: bool) -> io::Result<()> {
        for (pid, start) in procs {
            if on && self.denied == Some(*pid) {
                return Err(io::Error::other("access denied"));
            }
            let p = self.m.procs.get_mut(pid).filter(|p| p.start == *start);
            p.unwrap().stopped = on;
        }
        self.note(if on { "hold" } else { "free" }, procs);
        Ok(())
    }
    fn rank(&mut self, procs: &[Id], level: Level) -> io::Result<Vec<String>> {
        if self.no_rank {
            return Err(io::Error::other("no rights"));
        }
        self.note(level.name(), procs);
        Ok(vec!["memory not set".into()])
    }
    fn level(&mut self, _: u32) -> Level {
        self.before
    }
    fn cap(&mut self, key: Id, procs: &[Id], percent: Option<u8>) -> io::Result<Vec<String>> {
        if self.no_cap {
            return Err(io::Error::other("refused"));
        }
        self.note(&format!("cap {} {percent:?}", key.0), procs);
        Ok(Vec::new())
    }
    fn slowed(&mut self) -> io::Result<Vec<Slowed>> {
        Ok(self.slowed.clone())
    }
    fn keep(&mut self, is: &Slowed) -> io::Result<()> {
        self.forget(is.key)?;
        self.slowed.push(is.clone());
        Ok(())
    }
    fn forget(&mut self, key: Id) -> io::Result<()> {
        self.slowed.retain(|s| s.key != key);
        Ok(())
    }
    fn ask(&mut self, (pid, _): Id) -> io::Result<bool> {
        self.log.push(format!("ask {pid}"));
        Ok(!self.deaf)
    }
    fn end(&mut self, (pid, start): Id) -> io::Result<()> {
        assert_eq!(self.m.procs[&pid].start, start);
        self.m.procs.remove(&pid);
        self.log.push(format!("end {pid}"));
        Ok(())
    }
    fn tell(&mut self, run: &str, _: &Path, deed: Deed) -> io::Result<Option<String>> {
        self.log.push(format!("{deed:?} {run}"));
        let answer = self.answer.transpose().map_err(io::Error::other)?;
        Ok(answer.map(str::to_owned))
    }
    fn living(&mut self, _: &Path, _: &Machine) -> io::Result<Option<Living>> {
        Ok(self.living.clone())
    }
    fn wait(&mut self) -> Duration {
        self.waited += Duration::from_secs(1);
        // What may run and was asked ends now.
        let polite = &self.polite;
        self.m
            .procs
            .retain(|pid, p| p.stopped || !polite.contains(pid));
        self.waited
    }
}

impl Made {
    fn note(&mut self, what: &str, procs: &[Id]) {
        let mut pids: Vec<_> = procs.iter().map(|p| p.0).collect();
        pids.sort();
        self.log.push(format!("{what} {pids:?}"));
    }

    pub fn does(&mut self, deed: Deed, target: &Target) -> Answer {
        self.log.clear();
        act(deed, target, "T1 by Codex", self)
    }

    fn left(&self) -> Vec<u32> {
        self.m.procs.keys().copied().collect()
    }
}

fn proc(parent: u32, start: u64) -> Proc {
    Proc {
        parent,
        start,
        ..Proc::default()
    }
}

/// 1 the system, 2 a shell with an agent 10 and its children, 3 another
/// shell in which this Aeon (9) runs.
pub(crate) fn some() -> Made {
    let mut made = Made::default();
    made.m.own = 9;
    made.m.procs = BTreeMap::from([
        (1, proc(0, 1)),
        (2, proc(1, 5)),
        (3, proc(1, 5)),
        (9, proc(3, 50)),
        (10, proc(2, 10)),
        (11, proc(10, 11)),
        (12, proc(11, 12)),
        // Its parent's number was another's before.
        (13, proc(10, 4)),
    ]);
    made
}

pub(crate) const AGENT: Target = Target::Tree(10, 10);

#[test]
fn a_tree_is_frozen_whole_and_goes_on_whole() {
    let mut made = some();
    let done = made.does(Deed::Freeze, &AGENT);
    assert_eq!(done.unwrap(), "T1 by Codex: frozen");
    assert_eq!(made.log, ["hold [10, 11, 12]"]);
    let again = made.does(Deed::Freeze, &AGENT).unwrap_err();
    assert_eq!(again, "T1 by Codex not frozen: it is frozen already");
    assert!(made.log.is_empty());
    let done = made.does(Deed::Resume, &AGENT);
    assert_eq!(done.unwrap(), "T1 by Codex: goes on");
    assert_eq!(made.log, ["free [10, 11, 12]"]);
    let again = made.does(Deed::Resume, &AGENT).unwrap_err();
    assert_eq!(again, "T1 by Codex not resumed: it is not frozen");
}

#[test]
fn what_starts_while_it_is_frozen_is_frozen_too() {
    let mut made = some();
    made.late = vec![(21, 11), (20, 12)];
    made.does(Deed::Freeze, &AGENT).unwrap();
    assert_eq!(made.log, ["hold [10, 11, 12, 20]", "hold [21]"]);
    assert!(made.m.procs[&20].stopped && made.m.procs[&21].stopped);
    assert!(!made.m.procs[&2].stopped && !made.m.procs[&13].stopped);
}

#[test]
fn a_freeze_that_fails_leaves_nothing_frozen() {
    let mut made = some();
    made.denied = Some(12);
    let why = made.does(Deed::Freeze, &AGENT).unwrap_err();
    assert_eq!(why, "T1 by Codex not frozen: access denied");
    assert!(made.m.procs.values().all(|p| !p.stopped));
}

#[test]
fn another_process_with_the_number_is_never_touched() {
    for target in [Target::Tree(10, 9), Target::Tree(99, 1)] {
        for deed in [
            Deed::Freeze,
            Deed::Resume,
            Deed::Halt,
            Deed::Priority(Level::Low),
            Deed::Slow(25),
            Deed::FullSpeed,
        ] {
            let mut made = some();
            let why = made.does(deed, &target).unwrap_err();
            assert!(why.ends_with(": its process has ended"), "{why}");
            assert!(made.log.is_empty(), "{:?}", made.log);
        }
    }
}

#[test]
fn aeon_and_what_it_runs_in_are_never_touched() {
    for target in [Target::Tree(9, 50), Target::Tree(3, 5), Target::Tree(1, 1)] {
        for deed in [
            Deed::Freeze,
            Deed::Resume,
            Deed::Halt,
            Deed::Priority(Level::Idle),
            Deed::Slow(25),
            Deed::FullSpeed,
        ] {
            let mut made = some();
            let why = made.does(deed, &target).unwrap_err();
            assert!(why.ends_with(": this Aeon runs inside it"), "{why}");
            assert!(made.log.is_empty(), "{:?}", made.log);
        }
    }
    // The same for a run.
    let mut made = some();
    made.living = Some(run(3, &[]));
    for deed in [
        Deed::Freeze,
        Deed::Halt,
        Deed::Priority(Level::Low),
        Deed::Slow(25),
    ] {
        let why = made.does(deed, &a_run()).unwrap_err();
        assert!(why.ends_with(": this Aeon runs inside it"), "{why}");
        assert!(made.log.is_empty());
    }
}

#[test]
fn a_run_below_a_session_is_not_the_sessions() {
    let mut made = some();
    made.m.procs.get_mut(&11).unwrap().wrapper = true;
    made.does(Deed::Freeze, &AGENT).unwrap();
    assert_eq!(made.log, ["hold [10]"]);
    // Nor is what that run carries a task without one.
    let why = made.does(Deed::Halt, &Target::Tree(12, 12)).unwrap_err();
    assert!(why.contains("runs under an `aeon run`"), "{why}");
    assert!(made.log.is_empty());
}

#[test]
fn a_halt_asks_first_and_ends_what_is_left_after_the_time_of_a_run() {
    let mut made = some();
    made.polite = vec![10, 11, 12];
    let done = made.does(Deed::Halt, &AGENT);
    assert_eq!(done.unwrap(), "T1 by Codex: halted");
    assert_eq!(made.log, ["ask 10", "ask 11", "ask 12"]);
    assert_eq!(made.left(), [1, 2, 3, 9, 13]);

    // 12 ignores it; what its parents left behind stays the tree's.
    let mut made = some();
    made.polite = vec![10, 11];
    made.does(Deed::Halt, &AGENT).unwrap();
    assert_eq!(made.log.last().unwrap(), "end 12");
    assert_eq!(made.log.len(), 4);
    assert!(made.waited >= GRACE);
    assert_eq!(made.left(), [1, 2, 3, 9, 13]);

    // Nothing can be asked: no wait for nothing.
    let mut made = some();
    made.deaf = true;
    made.does(Deed::Halt, &AGENT).unwrap();
    assert!(made.waited < GRACE);
    assert_eq!(made.left(), [1, 2, 3, 9, 13]);
}

#[test]
fn a_frozen_tree_goes_on_to_hear_that_it_is_to_end() {
    let mut made = some();
    made.does(Deed::Freeze, &AGENT).unwrap();
    made.polite = vec![10, 11, 12];
    made.does(Deed::Halt, &AGENT).unwrap();
    assert_eq!(
        made.log,
        ["ask 10", "ask 11", "ask 12", "free [10, 11, 12]"]
    );
    assert_eq!(made.left(), [1, 2, 3, 9, 13]);
}

#[test]
fn a_priority_goes_to_the_whole_tree_and_names_what_was_not_set() {
    let mut made = some();
    let done = made.does(Deed::Priority(Level::Low), &AGENT);
    assert_eq!(done.unwrap(), "T1 by Codex: priority Low; memory not set");
    assert_eq!(made.log, ["Low [10, 11, 12]"]);
}

fn run(wrapper: u32, members: &[Id]) -> Living {
    Living {
        run: "r1".into(),
        task: "T1".into(),
        agent: "Codex".into(),
        dir: "logs/r1".into(),
        wrapper,
        members: members
            .iter()
            .map(|(pid, start)| Member::outside(*pid, *start, "x", None))
            .collect(),
        ..Living::default()
    }
}

fn a_run() -> Target {
    Target::Run("r1".into(), "logs/r1".into())
}

#[test]
fn a_run_is_frozen_by_its_own_aeon_run_and_its_answer_counts() {
    let mut made = some();
    made.living = Some(run(2, &[(11, 11), (10, 10)]));
    made.answer = Some(Err("failed: no freezer"));
    let why = made.does(Deed::Freeze, &a_run()).unwrap_err();
    assert_eq!(why, "T1 by Codex not frozen: failed: no freezer");
    made.answer = Some(Ok("paused"));
    let done = made.does(Deed::Freeze, &a_run()).unwrap();
    assert_eq!(done, "T1 by Codex: frozen");
    assert_eq!(made.log, ["Freeze r1"], "no process is touched");
    made.answer = Some(Ok("resumed"));
    let done = made.does(Deed::Resume, &a_run()).unwrap();
    assert_eq!(done, "T1 by Codex: goes on");
    assert_eq!(made.waited, Duration::ZERO, "the answer is there");
    made.answer = None;
    let done = made.does(Deed::Priority(Level::High), &a_run()).unwrap();
    assert!(done.starts_with("T1 by Codex: priority High"));
    assert_eq!(made.log, ["High [10, 11]"]);
    made.does(Deed::Halt, &a_run()).unwrap();
    assert_eq!(made.log, ["Halt r1"]);
}

#[test]
fn a_run_that_is_gone_can_only_be_halted() {
    let mut made = some();
    for deed in [Deed::Freeze, Deed::Priority(Level::Low)] {
        let why = made.does(deed, &a_run()).unwrap_err();
        assert!(why.ends_with("its `aeon run` has ended"), "{why}");
        assert!(made.log.is_empty());
    }
    // What it left behind ends.
    made.does(Deed::Halt, &a_run()).unwrap();
    assert_eq!(made.log, ["Halt r1"]);
}

#[test]
fn a_name_is_a_run_id_first_then_a_task_with_one_run() {
    let named = |run: &str, task: &str| Living {
        run: run.into(),
        task: task.into(),
        ..self::run(2, &[])
    };
    let runs = || {
        vec![
            named("a", "T1"),
            named("b", "T2"),
            named("T2", "T3"),
            named("c", "T1"),
        ]
    };
    let id = |name| match pick(name, runs()) {
        Ok(Some((Target::Run(run, _), _))) => run,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        (id("b"), id("T2"), id("T3")),
        ("b".into(), "T2".into(), "T2".into())
    );
    let why = pick("T1", runs()).unwrap_err().to_string();
    assert_eq!(why, "T1 has several runs: name one of a, c");
    assert_eq!(pick("T4", runs()).unwrap(), None);
}

#[test]
fn a_level_has_a_name_in_any_case_and_realtime_is_none() {
    for level in Level::ALL {
        assert_eq!(Level::from_name(&level.name().to_uppercase()), Some(level));
    }
    assert_eq!(Level::from_name("realtime"), None);
}

#[test]
fn the_settings_turn_the_acts_on_and_a_variable_goes_first() {
    let home = crate::scratch::test_dir("acts-settings");
    let var = |value: Option<&'static str>| move |_: &str| value.map(str::to_owned);
    assert!(!on(var(None)) && on(var(Some("1"))));
    let _trial = crate::settings::tests::trial(&home, "[screen]\nactions = on");
    assert!(on(var(None)) && on(var(Some(""))) && !on(var(Some("0"))));
}
