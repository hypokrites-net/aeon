// SPDX-License-Identifier: BSD-3-Clause
//! Fixture process lists and a clock of their own: no process is started,
//! looked up or ended here.
use super::*;
use std::fs;

const MIN: u64 = 60_000;
/// 2026-12-21T12:00:00Z, when the fixture runs start.
const T0: u64 = 1_797_854_400_000;
const WRAPPER: u32 = 100;
const ROOT: u32 = 101;
const CHILD: u32 = 102;

fn ts(ms: u64) -> String {
    log::stamp(ms)
}

/// A process that began `began` ms after T0; its exact start says so too.
fn proc(parent: u32, began: i64, name: &str) -> Proc {
    let began = T0.checked_add_signed(began).unwrap();
    Proc {
        parent,
        start: began * 10,
        began,
        name: name.into(),
        bytes: 1 << 20,
        wrapper: false,
        stopped: false,
    }
}

fn wrapper(began: i64) -> Proc {
    Proc {
        wrapper: true,
        ..proc(1, began, "aeon")
    }
}

/// The machine `after` ms after T0; it started a day before.
fn machine(after: u64, procs: &[(u32, Proc)]) -> Machine {
    Machine {
        now: T0 + after,
        boot: T0 - 1440 * MIN,
        id: "boot-1".into(),
        own: 999,
        procs: procs.iter().cloned().collect(),
    }
}

struct Case {
    root: crate::scratch::Scratch,
}

impl Case {
    fn new(name: &str) -> Self {
        let root = crate::scratch::test_dir(&format!("condition-{name}"));
        fs::create_dir_all(root.join("logs/r")).unwrap();
        Self { root }
    }

    fn dir(&self) -> PathBuf {
        self.root.join("logs/r")
    }

    fn write(&self, rows: &[Value]) {
        let text: String = rows
            .iter()
            .map(|r| {
                let mut r = r.clone();
                r["schema"] = 1.into();
                r["run_id"] = "r".into();
                format!("{r}\n")
            })
            .collect();
        let mut file = File::options()
            .create(true)
            .append(true)
            .open(self.dir().join("actions.jsonl"))
            .unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    fn log(&self) -> Log {
        let mut log = Log::open(&self.dir());
        log.read().unwrap();
        log
    }

    fn judge(&self, m: &Machine) -> Option<Zombie> {
        judge(&self.log(), None, m)
    }

    fn events(&self, events: &[Value]) {
        for e in events {
            crate::chain::append_value(&self.root, crate::chain::Log::Events, e).unwrap();
        }
    }

    fn written(&self) -> Vec<Value> {
        source::events(&self.root).unwrap()
    }

    /// The run as the events tell of it: begun, and its log folder.
    fn begun(&self) {
        let dir = self.dir().to_string_lossy().replace('\\', "/");
        let url = match dir.starts_with('/') {
            true => format!("file://{dir}/stdout.log"),
            false => format!("file:///{dir}/stdout.log"),
        };
        let mut logs = event(a2a::ARTIFACT_TYPE, T0 + 2);
        logs["data"] = json!({"artifact": {"name": "logs", "parts": [{"url": url}]}});
        self.events(&[
            status("TASK_STATE_SUBMITTED", T0),
            status("TASK_STATE_WORKING", T0 + 1),
            logs,
        ]);
    }
}

fn event(kind: &str, at: u64) -> Value {
    json!({"type": kind, "id": format!("e-{at}"), "time": ts(at), "lmrun": "r",
        "lmtask": "T1", "lmagent": "Codex", "lmproject": "Aeon", "data": {}})
}

fn status(state: &str, at: u64) -> Value {
    let mut e = event(a2a::STATUS_TYPE, at);
    e["data"] = json!({"status": {"state": state}});
    e
}

/// The start of a run, of its command and of a process below that.
fn started() -> Vec<Value> {
    let kind = if cfg!(windows) {
        "windows-job"
    } else {
        "linux-pgroup"
    };
    vec![
        json!({"type": "start", "ts": ts(T0 + 10), "agent": "Codex", "task": "T1",
            "containment": kind, "boot": "boot-1",
            "wrapper": {"pid": WRAPPER, "started": (T0 - 50) * 10}}),
        json!({"type": "proc_start", "ts": ts(T0 + 20), "pid": ROOT, "ppid": WRAPPER,
            "started": (T0 + 5) * 10, "command": "codex"}),
        json!({"type": "proc_start", "ts": ts(T0 + 600), "pid": CHILD, "ppid": ROOT,
            "started": (T0 + 500) * 10, "command": "cargo"}),
    ]
}

/// The same from an Aeon that did not record starts.
fn old() -> Vec<Value> {
    let mut rows = started();
    for r in &mut rows {
        let r = r.as_object_mut().unwrap();
        for k in ["started", "wrapper", "boot"] {
            r.remove(k);
        }
    }
    rows
}

fn end(at: u64) -> Value {
    json!({"type": "end", "ts": ts(at), "exit_code": 0, "duration_ms": at - T0})
}

fn root() -> (u32, Proc) {
    (ROOT, proc(WRAPPER, 5, "codex"))
}

fn child() -> (u32, Proc) {
    (CHILD, proc(ROOT, 500, "cargo"))
}

fn kind(z: &Option<Zombie>) -> Option<&'static str> {
    z.as_ref().map(|z| z.kind.name())
}

fn pids(z: &Option<Zombie>) -> Vec<u32> {
    let members = z.iter().flat_map(|z| &z.members);
    members.map(|p| p.pid).collect()
}

#[test]
fn a_run_no_process_carries_is_lost() {
    for (name, rows) in [("lost", started()), ("lost-old", old())] {
        let case = Case::new(name);
        case.write(&rows);
        let all = [(WRAPPER, wrapper(-50)), root(), child()];
        assert_eq!(case.judge(&machine(MIN, &all)), None, "{name}: it runs");
        let z = case.judge(&machine(5 * MIN, &[(7, proc(1, 0, "shell"))]));
        assert_eq!(kind(&z), Some("lost"), "{name}");
        let z = z.unwrap();
        assert_eq!((z.task.as_str(), z.agent.as_str()), ("T1", "Codex"));
        assert_eq!(z.why, "no process carries it, last sign of life 4m ago");
        assert_eq!(z.bytes(), None);
    }
}

#[test]
fn a_log_without_a_time_is_not_taken_for_one_from_before_the_restart() {
    let case = Case::new("timeless");
    case.write(&[json!({"type": "start", "agent": "Codex"})]);
    assert_eq!(case.judge(&machine(MIN, &[])), None);
}

#[test]
fn a_reused_number_is_not_the_process_that_had_it() {
    for (name, rows) in [("reused", started()), ("reused-old", old())] {
        let case = Case::new(name);
        case.write(&rows);
        let others = [
            (WRAPPER, wrapper(3 * MIN as i64)),
            (ROOT, proc(1, 4 * MIN as i64, "editor")),
            (CHILD, proc(ROOT, 5 * MIN as i64, "shell")),
        ];
        let z = case.judge(&machine(9 * MIN, &others));
        assert_eq!((kind(&z), pids(&z)), (Some("lost"), vec![]), "{name}");
    }
    // Recorded starts tell even one that began a moment later.
    let case = Case::new("reused-soon");
    case.write(&started());
    let soon = [(ROOT, proc(1, 6, "editor"))];
    assert_eq!(kind(&case.judge(&machine(MIN, &soon))), Some("lost"));
}

/// Seen on a real log: a file sync program that began before the run was
/// listed as its child, for its gone parent's number had passed to the run.
#[test]
fn a_program_older_than_the_run_is_not_its_process() {
    for (name, rows) in [("older", started()), ("older-old", old())] {
        let case = Case::new(name);
        case.write(&rows);
        let mut row = json!({"type": "proc_start", "ts": ts(T0 + 700), "pid": 300,
            "ppid": ROOT, "command": "sync"});
        if name == "older" {
            row["started"] = ((T0 - 40 * MIN) * 10).into();
        }
        case.write(&[row, end(T0 + MIN)]);
        let sync = (300, proc(ROOT, -40 * MIN as i64, "sync"));
        let m = machine(2 * MIN, &[sync]);
        assert_eq!(case.judge(&m), None, "{name}");
        let mut hands = Fake::new(m);
        assert_eq!(end_tree(&case.dir(), &mut hands, "test").unwrap(), None);
        assert!(hands.ended.is_empty() && hands.asked == 0);
    }
    // One begun during the run, that the looks before did not list.
    let case = Case::new("older-during");
    case.write(&old());
    let sample = |at| json!({"type": "sample", "ts": ts(at), "cpu_ms": 1});
    let row = |pid: u32| {
        json!({"type": "proc_start", "ts": ts(T0 + 5 * MIN + 500), "pid": pid,
        "ppid": ROOT, "command": "x"})
    };
    case.write(&[sample(T0 + 5 * MIN), row(300), row(301), end(T0 + 6 * MIN)]);
    let sync = (300, proc(ROOT, MIN as i64, "sync"));
    let child = (301, proc(ROOT, 5 * MIN as i64 + 200, "cargo"));
    let z = case.judge(&machine(7 * MIN, &[sync, child]));
    assert_eq!((kind(&z), pids(&z)), (Some("leftover"), vec![301]));
}

#[test]
fn after_a_restart_of_the_machine_no_run_lives() {
    let case = Case::new("reboot");
    case.write(&started());
    // The same numbers with the same count of ticks, in the next start.
    let mut m = machine(60 * MIN, &[(WRAPPER, wrapper(-50)), root(), child()]);
    m.id = "boot-2".into();
    m.boot = T0 + 50 * MIN;
    let z = case.judge(&m);
    assert_eq!((kind(&z), pids(&z)), (Some("lost"), vec![]));
    // All starts newer, and a run that had ended: nothing is left of it.
    case.write(&[end(T0 + 2 * MIN)]);
    assert_eq!(case.judge(&m), None);
    let old_log = Case::new("reboot-old");
    old_log.write(&old());
    let newer = 51 * MIN as i64;
    m.procs = [(WRAPPER, wrapper(newer)), (ROOT, proc(WRAPPER, newer, "x"))].into();
    assert_eq!(kind(&old_log.judge(&m)), Some("lost"));
    // A log that names no process at all: only the restart tells.
    let bare = Case::new("reboot-bare");
    bare.write(&old()[..1]);
    assert_eq!(kind(&bare.judge(&m)), Some("lost"));
    m.boot = T0 - MIN;
    assert_eq!(bare.judge(&m), None);
}

/// A restart of the machine is told by its own identity, not only by time:
/// a clock set back makes a new start look old.
#[test]
fn another_start_of_the_machine_is_told_by_its_identity() {
    let case = Case::new("boot-id");
    case.write(&started());
    let mut m = machine(MIN, &[(WRAPPER, wrapper(-50)), root()]);
    assert_eq!(case.judge(&m), None);
    m.id = "boot-2".into();
    assert_eq!(kind(&case.judge(&m)), Some("lost"));
}

#[test]
fn a_process_whose_aeon_run_is_gone_is_an_orphan() {
    for (name, rows) in [("orphan", started()), ("orphan-old", old())] {
        let case = Case::new(name);
        case.write(&rows);
        let z = case.judge(&machine(MIN, &[root(), child()]));
        assert_eq!(
            (kind(&z), pids(&z)),
            (Some("orphan"), vec![ROOT, CHILD]),
            "{name}"
        );
        let z = z.unwrap();
        assert_eq!(z.why, "its aeon run (pid 100) is gone");
        assert_eq!(z.bytes(), Some(2 << 20));
        // The number of its `aeon run` went to another: still an orphan.
        let taken = [(WRAPPER, wrapper(MIN as i64)), root()];
        let z = case.judge(&machine(2 * MIN, &taken));
        assert_eq!(kind(&z), Some("orphan"), "{name}");
        // Whatever started `aeon run` may leave: that is no orphan.
        let mut alone = wrapper(-50);
        alone.parent = 4242;
        assert_eq!(case.judge(&machine(MIN, &[(WRAPPER, alone), root()])), None);
    }
}

#[test]
fn processes_that_outlive_their_run_are_leftover() {
    let case = Case::new("leftover");
    case.write(&started());
    // A daemon leaves the tree, so the log says it exited.
    case.write(&[
        json!({"type": "proc_exit", "ts": ts(T0 + MIN), "pid": CHILD, "exit_code": null}),
        end(T0 + 2 * MIN),
    ]);
    assert_eq!(case.judge(&machine(3 * MIN, &[])), None, "all ended");
    let procs = [
        (CHILD, proc(1, 500, "server")),
        // Started by it, after the last sample.
        (103, proc(CHILD, 900, "worker")),
        // Its parent's number went to the server after it had begun.
        (104, proc(CHILD, 100, "stranger")),
        (105, proc(1, 700, "other")),
    ];
    let z = case.judge(&machine(62 * MIN, &procs));
    assert_eq!((kind(&z), pids(&z)), (Some("leftover"), vec![CHILD, 103]));
    assert_eq!(z.unwrap().why, "the run ended 1h00m ago, these still live");
}

/// A run may be a dispatcher that ends on purpose: the `aeon run` it left
/// and all below it is another run's, also where this one's log names it.
#[test]
fn what_another_aeon_run_carries_is_not_left_over() {
    let case = Case::new("dispatcher");
    case.write(&started());
    case.write(&[
        json!({"type": "proc_start", "ts": ts(T0 + 900), "pid": 110, "ppid": ROOT,
            "started": (T0 + 800) * 10}),
        json!({"type": "proc_start", "ts": ts(T0 + 950), "pid": 111, "ppid": 110,
            "started": (T0 + 850) * 10}),
        end(T0 + MIN),
    ]);
    let inner = [(110, wrapper(800)), (111, proc(110, 850, "codex"))];
    assert_eq!(case.judge(&machine(2 * MIN, &inner)), None);
    // Once that `aeon run` is gone, what it left was started here too.
    let z = case.judge(&machine(2 * MIN, &inner[1..]));
    assert_eq!((kind(&z), pids(&z)), (Some("leftover"), vec![111]));
    // The Aeon that looks is no leftover.
    let mut m = machine(2 * MIN, &[(111, proc(1, 850, "aeon"))]);
    m.own = 111;
    assert_eq!(case.judge(&m), None);
}

/// Samples every half second from `from` to `to`, with nothing new in them.
fn still(from: u64, to: u64) -> Vec<Value> {
    (from..to)
        .step_by(500)
        .map(|t| {
            json!({"type": "sample", "ts": ts(T0 + t), "cpu_ms": 7, "last_output_ms": T0,
                "last_progress": ts(T0 + 1000), "state": "running"})
        })
        .collect()
}

#[test]
fn a_living_run_without_a_sign_of_work_for_30_minutes_is_stalled() {
    let procs = [(WRAPPER, wrapper(-50)), root()];
    let case = Case::new("stalled");
    case.write(&started());
    case.write(&still(1000, 1000 + 29 * MIN));
    assert_eq!(case.judge(&machine(30 * MIN, &procs)), None);
    case.write(&still(1000 + 29 * MIN, 1500 + 30 * MIN));
    let z = case.judge(&machine(31 * MIN, &procs));
    assert_eq!(kind(&z), Some("stalled"));
    assert_eq!(
        z.unwrap().why,
        "no output, processor use or file change for 30m"
    );
    // Waiting for the user's answer is not stalled.
    let waits = Begun {
        waiting: true,
        ..Begun::default()
    };
    let m = machine(31 * MIN, &procs);
    assert_eq!(judge(&case.log(), Some(&waits), &m), None);
    assert_eq!(
        kind(&judge(&case.log(), Some(&Begun::default()), &m)),
        Some("stalled")
    );
    // Nor is a paused run.
    case.write(&[json!({"type": "signal", "ts": ts(T0 + 31 * MIN), "outcome": "paused"})]);
    assert_eq!(case.judge(&m), None);
    assert_eq!(
        kind(&case.judge(&machine(32 * MIN, &[(WRAPPER, wrapper(-50))]))),
        Some("lost")
    );
}

#[test]
fn a_run_slowed_on_purpose_is_not_stalled() {
    let case = Case::new("slowed");
    case.write(&started());
    case.write(&still(1000, 1500 + 30 * MIN));
    case.begun();
    let m = machine(31 * MIN, &[(WRAPPER, wrapper(-50)), root()]);
    let (dirs, id) = ([case.dir()], || vec![json!({"run_id": "r"})]);
    let other = BTreeSet::from([(ROOT, 1)]);
    let mine = BTreeSet::from([(ROOT, root().1.start)]);
    for (slow, stalled) in [(BTreeSet::new(), true), (other, true), (mine, false)] {
        let found = Watch::default().scan_but(&slow, &case.root, &m).unwrap();
        assert_eq!(found.len(), usize::from(stalled), "{slow:?}");
        let mut rows = id();
        mark(&mut rows, &dirs, &case.root, &m, &slow, |_| None).unwrap();
        assert_eq!(rows[0]["zombie"].is_object(), stalled, "{slow:?}");
    }
}

#[test]
fn processor_use_output_and_files_each_count_as_work() {
    for (key, value) in [
        ("cpu_ms", json!(8)),
        ("last_output_ms", json!(T0 + 9)),
        ("last_progress", json!(ts(T0 + 2000))),
    ] {
        let case = Case::new(key);
        case.write(&started());
        case.write(&still(1000, 1000 + 20 * MIN));
        let mut later = still(1000 + 20 * MIN, 1000 + 40 * MIN);
        for row in &mut later {
            row[key] = value.clone();
        }
        case.write(&later);
        let m = machine(41 * MIN, &[(WRAPPER, wrapper(-50)), root()]);
        assert_eq!(case.judge(&m), None, "{key}");
    }
}

#[test]
fn a_machine_that_slept_shows_no_stall() {
    let case = Case::new("sleep");
    case.write(&started());
    case.write(&still(1000, 5 * MIN));
    // Asleep for eight hours; the run goes on where it was.
    let woke = 485 * MIN;
    case.write(&still(woke, woke + 5 * MIN));
    let procs = [(WRAPPER, wrapper(-50)), root()];
    assert_eq!(case.judge(&machine(woke + 5 * MIN, &procs)), None);
    case.write(&still(woke + 5 * MIN, woke + 26 * MIN));
    let z = case.judge(&machine(woke + 26 * MIN, &procs));
    assert_eq!(kind(&z), Some("stalled"), "30 minutes awake");
}

#[test]
fn what_the_facts_do_not_tell_is_not_said() {
    // Nothing names a process: an unknown writer's log, or its first line.
    let case = Case::new("unknown");
    case.write(&[json!({"type": "start", "ts": ts(T0), "agent": "Codex"})]);
    assert_eq!(case.judge(&machine(600 * MIN, &[])), None);
    // It ran on the other kind of system, whose numbers mean nothing here.
    let case = Case::new("elsewhere");
    let mut rows = started();
    rows[0]["containment"] = if cfg!(windows) {
        "linux-cgroup"
    } else {
        "windows-job"
    }
    .into();
    case.write(&rows);
    assert_eq!(case.judge(&machine(600 * MIN, &[])), None);
}

#[test]
fn a_log_is_read_on_and_a_new_one_from_its_start() {
    let case = Case::new("tail");
    case.write(&started()[..2]);
    let path = case.dir().join("actions.jsonl");
    let whole = fs::read_to_string(&path).unwrap();
    let mut log = case.log();
    assert_eq!(log.named.len(), 1);
    // A half-written line waits for its end.
    let line = format!("{}\n", started()[2]);
    fs::write(&path, format!("{whole}{}", &line[..20])).unwrap();
    log.read().unwrap();
    assert_eq!(log.named.len(), 1);
    fs::write(&path, format!("{whole}{line}")).unwrap();
    log.read().unwrap();
    log.read().unwrap();
    assert_eq!(log.named.len(), 2);
    // The same run begun again, and by now with a longer log.
    let mut again = started();
    again[0]["ts"] = ts(T0 + 5 * MIN).into();
    again[0]["wrapper"]["pid"] = 200.into();
    fs::remove_file(&path).unwrap();
    case.write(&again);
    case.write(&still(MIN, 2 * MIN));
    log.read().unwrap();
    assert_eq!(log.wrapper.as_ref().unwrap().pid, 200);
    assert_eq!((log.named.len(), log.start), (2, T0 + 5 * MIN));
}

#[test]
fn a_lost_run_is_closed_once_after_two_scans_a_minute_apart() {
    let case = Case::new("close");
    case.begun();
    case.write(&started());
    let before = case.written().len();
    // Two Aeons look at the same log.
    let (mut one, mut two) = (Watch::default(), Watch::default());
    let at = |after| machine(after, &[]);
    for watch in [&mut one, &mut two] {
        assert_eq!(watch.scan(&case.root, &at(5 * MIN)).unwrap().len(), 1);
        assert_eq!(watch.scan(&case.root, &at(6 * MIN - 1)).unwrap().len(), 1);
    }
    assert_eq!(case.written().len(), before, "not yet a minute");
    // Another holds the lock: nothing is written, and it stays lost.
    let lock = File::create(case.root.join("events.lock")).unwrap();
    let held = crate::HeldLock::try_new(lock).unwrap().unwrap();
    assert_eq!(one.scan(&case.root, &at(6 * MIN)).unwrap().len(), 1);
    assert_eq!(case.written().len(), before);
    drop(held);
    assert!(one.scan(&case.root, &at(6 * MIN)).unwrap().is_empty());
    assert!(two.scan(&case.root, &at(6 * MIN)).unwrap().is_empty());
    // One that had read the log before the first closed it.
    let begun = own::runs(&case.written()[..before])["r"].begun().unwrap();
    assert!(close(&case.root, "r", &begun, "why", T0 + 7 * MIN).unwrap());
    let events = case.written();
    assert_eq!(events.len(), before + 1);
    let last = events.last().unwrap();
    assert!(crate::protocol::cloudevent::valid(last));
    assert_eq!(last["data"]["metadata"][own::END], "lost");
    assert_eq!(
        (&last["lmrun"], &last["lmtask"]),
        (&json!("r"), &json!("T1"))
    );
    assert_eq!(last["lmproject"], "Aeon");
    assert_eq!(last["time"], ts(T0 + 6 * MIN));
}

#[test]
fn a_run_that_is_only_lost_for_a_moment_is_not_closed() {
    let case = Case::new("moment");
    case.begun();
    case.write(&started());
    let before = case.written().len();
    let mut watch = Watch::default();
    let alive = [(WRAPPER, wrapper(-50)), root()];
    for (after, procs) in [(5, &[][..]), (6, &alive), (7, &[])] {
        watch
            .scan(&case.root, &machine(after * MIN, procs))
            .unwrap();
        assert_eq!(case.written().len(), before, "{after}");
    }
}

#[test]
fn a_closed_run_is_neither_landed_nor_failed_and_a_real_end_wins() {
    let case = Case::new("counts");
    case.begun();
    case.write(&started());
    let mut watch = Watch::default();
    for after in [5, 7] {
        watch.scan(&case.root, &machine(after * MIN, &[])).unwrap();
    }
    let now: chrono::DateTime<chrono::Utc> = "2026-12-21T13:00:00Z".parse().unwrap();
    let words = |facts: own::Facts, strikes: &crate::strike::Strikes| {
        let words = facts.split(strikes).day(now).words().into_iter();
        words.map(|(_, word)| word).collect::<Vec<_>>().join("  ")
    };
    let day = |events: &[Value]| words(own::facts_of(&own::runs(events)), &Default::default());
    let mut events = case.written();
    assert_eq!(day(&events), "landed not reported  failed 0  lost 1");
    crate::ledger::own::catch_up(&case.root, Duration::from_secs(5)).unwrap();
    let strikes = crate::strike::Strikes::load(&case.root).unwrap();
    assert_eq!(
        words(own::facts(&case.root).unwrap(), &strikes),
        day(&events)
    );
    // No made-up length, exit code or result in the reports' records.
    let mut records = Vec::new();
    own::merge(&mut records, &case.root);
    let end = records.iter().find(|r| r["event"] == "end").unwrap();
    assert_eq!(end["reason"], "lost");
    for key in ["exit", "duration_s", "result"] {
        assert!(end.get(key).is_none(), "{key}: {end}");
    }
    assert!(!records.iter().any(|r| r["event"] == "outcome"));
    let rows = crate::protocol::recognise::rows(&events);
    assert_eq!(rows["T1"].stage.as_deref(), Some("lost"));
    // It lived after all, on a machine this Aeon could not see.
    events.push(status("TASK_STATE_COMPLETED", T0 + 9 * MIN));
    let begun = own::runs(&events)["r"].begun().unwrap();
    assert!(!begun.lost && begun.end.is_some());
    assert!(!day(&events).contains("lost"));
    let rows = crate::protocol::recognise::rows(&events);
    assert_eq!(rows["T1"].stage.as_deref(), Some("completed"));
    // Nor does a closing event that comes after the end change that.
    let mut late = events[events.len() - 2].clone();
    assert_eq!(late["data"]["metadata"][own::END], "lost");
    late["time"] = ts(T0 + 10 * MIN).into();
    events.push(late);
    let after = own::runs(&events)["r"].begun().unwrap();
    assert_eq!((after.lost, after.end), (false, begun.end));
}

#[test]
fn an_outcome_of_work_aeon_did_not_start_is_no_run() {
    let case = Case::new("outcome");
    case.events(&[event(crate::protocol::cdevents::CHANGE_MERGED, T0)]);
    let mut watch = Watch::default();
    let mut m = machine(600 * MIN, &[]);
    m.boot = T0 + 500 * MIN;
    for _ in 0..2 {
        m.now += 2 * MIN;
        assert!(watch.scan(&case.root, &m).unwrap().is_empty());
    }
    assert_eq!(case.written().len(), 1);
}

#[test]
fn a_run_whose_log_is_gone_is_lost_only_after_a_restart() {
    let case = Case::new("gone");
    case.begun();
    let events = case.written();
    let look = |m: &Machine| {
        Watch::default()
            .look(&events, m)
            .remove("r")
            .unwrap()
            .zombie
    };
    let mut m = machine(600 * MIN, &[]);
    assert_eq!(look(&m), None, "nothing says which processes it had");
    m.boot = T0 + 500 * MIN;
    let z = look(&m);
    assert_eq!(kind(&z), Some("lost"));
    let z = z.unwrap();
    assert_eq!((z.task.as_str(), z.dir), ("T1", None));
    // An older start's log says nothing of this one.
    let mut rows = started();
    rows[0]["ts"] = ts(T0 - 60 * MIN).into();
    case.write(&rows);
    m.boot = T0 - 1440 * MIN;
    assert_eq!(look(&m), None);
}

#[test]
fn the_events_end_a_run_whose_log_has_no_end() {
    let case = Case::new("ended-event");
    case.begun();
    case.write(&started());
    case.events(&[status("TASK_STATE_FAILED", T0 + 2 * MIN)]);
    let events = case.written();
    let look = |procs| {
        let m = machine(5 * MIN, procs);
        Watch::default()
            .look(&events, &m)
            .remove("r")
            .unwrap()
            .zombie
    };
    assert_eq!(look(&[]), None);
    assert_eq!(kind(&look(&[root()])), Some("leftover"));
}

/// The fixture's own processes, ended only as the test says.
struct Fake {
    m: Machine,
    /// Ends when asked.
    polite: Vec<u32>,
    /// Appears when that process is ended.
    spawns: Vec<(u32, (u32, Proc))>,
    asked: usize,
    ended: Vec<u32>,
}

impl Fake {
    fn new(m: Machine) -> Self {
        Self {
            m,
            polite: Vec::new(),
            spawns: Vec::new(),
            asked: 0,
            ended: Vec::new(),
        }
    }

    fn remove(&mut self, pid: u32) {
        self.m.procs.remove(&pid);
        for (_, (pid, new)) in self.spawns.extract_if(.., |(of, _)| *of == pid) {
            self.m.procs.insert(pid, new);
        }
    }
}

impl Hands for Fake {
    fn machine(&mut self) -> io::Result<Machine> {
        Ok(self.m.clone())
    }
    fn ask(&mut self, run: &str, members: &[Member]) {
        assert_eq!(run, "r");
        self.asked += 1;
        for p in members {
            if self.polite.contains(&p.pid) {
                self.remove(p.pid);
            }
        }
    }
    fn end(&mut self, p: &Member) -> io::Result<bool> {
        if self
            .m
            .procs
            .get(&p.pid)
            .is_none_or(|is| is.start != p.start)
        {
            return Ok(false);
        }
        self.remove(p.pid);
        self.ended.push(p.pid);
        Ok(true)
    }
    fn wait(&mut self) -> bool {
        false
    }
}

#[test]
fn a_stop_ends_exactly_the_runs_own_tree() {
    let case = Case::new("stop");
    case.write(&started());
    // Killed in the middle of a line.
    let path = case.dir().join("actions.jsonl");
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("{text}{{\"schema\":1,\"ty")).unwrap();
    let mut hands = Fake::new(machine(
        MIN,
        &[
            root(),
            child(),
            (103, proc(CHILD, 900, "rustc")),
            (104, proc(1, 700, "other")),
            (105, wrapper(800)),
            (106, proc(105, 850, "codex")),
        ],
    ));
    hands.polite = vec![ROOT];
    hands.spawns = vec![(CHILD, (107, proc(CHILD, 70_000, "late")))];
    let n = end_tree(&case.dir(), &mut hands, "test").unwrap();
    assert_eq!(n, Some(3), "the command, cargo and rustc");
    assert_eq!(hands.asked, 1);
    assert_eq!(hands.ended, [CHILD, 103]);
    // `late` began below cargo as that was ended: nothing ties it to the run
    // any more, so it is left alone, as are the others.
    let left: Vec<_> = hands.m.procs.keys().copied().collect();
    assert_eq!(left, [104, 105, 106, 107]);
    // Each ended process is in the log, and the stop is.
    let text = fs::read_to_string(&path).unwrap();
    let rows: Vec<Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    // The half line is lost, and no line with it.
    assert_eq!(rows.len() + 1, text.lines().count());
    assert!(text.lines().any(|l| l == "{\"schema\":1,\"ty"), "{text}");
    let found: Vec<_> = rows.iter().filter(|r| r["found_by"] == "stop").collect();
    assert_eq!(found.len(), 1, "written once: {found:?}");
    let found = found[0];
    assert_eq!(found["pid"], 103);
    let stop = rows.last().unwrap();
    assert_eq!(
        (&stop["type"], &stop["processes"]),
        (&json!("stop"), &json!(3))
    );
    assert_eq!(stop["outcome"], "forced_after_grace");
    assert_eq!(stop["requested_by"], "test");
    // Nothing is left, so a second stop is not this one's.
    assert_eq!(end_tree(&case.dir(), &mut hands, "test").unwrap(), None);
}

#[test]
fn a_process_begun_while_the_tree_ends_is_ended_too() {
    let case = Case::new("respawn");
    case.write(&started());
    case.write(&[end(T0 + MIN)]);
    let mut hands = Fake::new(machine(2 * MIN, &[root(), child()]));
    // The command ends when asked, and cargo begins another by then.
    hands.polite = vec![ROOT];
    hands.spawns = vec![(ROOT, (108, proc(CHILD, 100_000, "late")))];
    let n = end_tree(&case.dir(), &mut hands, "test").unwrap();
    assert_eq!(n, Some(3));
    assert_eq!(hands.ended, [CHILD, 108]);
    assert!(hands.m.procs.is_empty());
}

#[test]
fn a_stop_refuses_what_the_run_is_not_known_to_have_started() {
    // The log of an older Aeon names numbers without their starts.
    let case = Case::new("refuse-old");
    case.write(&old());
    let mut hands = Fake::new(machine(MIN, &[root(), child()]));
    let e = end_tree(&case.dir(), &mut hands, "test").unwrap_err();
    assert!(e.to_string().contains("none is ended"), "{e}");
    // A number taken by another process between the look and the end.
    let case = Case::new("refuse-reused");
    case.write(&started());
    let z = case.judge(&machine(MIN, &[root()])).unwrap();
    let mut later = Fake::new(machine(MIN, &[(ROOT, proc(1, 50_000, "editor"))]));
    assert!(!later.end(&z.members[0]).unwrap());
    assert_eq!(end_tree(&case.dir(), &mut later, "test").unwrap(), None);
    // While its `aeon run` lives, that one stops it.
    let procs = [(WRAPPER, wrapper(-50)), root()];
    let mut alive = Fake::new(machine(MIN, &procs));
    assert_eq!(end_tree(&case.dir(), &mut alive, "test").unwrap(), None);
    // Also when it is stalled: the watchdog of its own ends that tree.
    let case = Case::new("refuse-stalled");
    case.write(&started());
    case.write(&still(MIN, 40 * MIN));
    let m = machine(40 * MIN, &procs);
    assert_eq!(kind(&case.judge(&m)), Some("stalled"));
    let mut stalled = Fake::new(m);
    assert_eq!(end_tree(&case.dir(), &mut stalled, "test").unwrap(), None);
    for hands in [hands, later, alive, stalled] {
        assert_eq!((hands.asked, hands.ended.len()), (0, 0));
    }
}

#[test]
fn runs_json_says_the_same() {
    let case = Case::new("json");
    case.begun();
    case.write(&started());
    let logs = case.root.join("logs");
    let run = |root: &Path, m: &Machine| -> Value {
        let mut out = Vec::new();
        super::super::supervise::runs_on(root, &case.root, None, Some(m), &mut out).unwrap();
        serde_json::from_slice(&out).unwrap()
    };
    let running = run(&logs, &machine(MIN, &[(WRAPPER, wrapper(-50)), root()]));
    assert!(running[0].get("zombie").is_none(), "{running}");
    let m = machine(5 * MIN, &[root()]);
    let rows = run(&logs, &m);
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(
        rows[0]["zombie"],
        json!({"condition": "orphan", "why": "its aeon run (pid 100) is gone",
            "age_ms": 5 * MIN - 10, "resident_bytes": 1 << 20,
            "processes": [{"pid": ROOT, "name": "codex", "resident_bytes": 1 << 20}]})
    );
    // Below another folder the events still know it.
    let empty = case.root.join("empty");
    fs::create_dir(&empty).unwrap();
    assert_eq!(run(&empty, &m)[0]["zombie"], rows[0]["zombie"]);
    let lost = run(&logs, &machine(5 * MIN, &[]));
    assert_eq!(lost[0]["state"], "lost");
    assert_eq!(lost[0]["zombie"]["resident_bytes"], Value::Null);
    // Closed, it is lost and in no condition any more.
    let mut watch = Watch::default();
    for after in [5, 7] {
        watch.scan(&case.root, &machine(after * MIN, &[])).unwrap();
    }
    let closed = run(&logs, &machine(8 * MIN, &[]));
    assert_eq!(closed[0]["state"], "lost");
    assert!(closed[0].get("zombie").is_none(), "{closed}");
    assert_eq!(run(&empty, &machine(8 * MIN, &[])), json!([]));
}

#[test]
fn a_stop_finds_the_folder_the_events_name() {
    let case = Case::new("folder");
    case.begun();
    assert_eq!(folder(&case.root, "r"), None, "no log there");
    case.write(&started());
    let found = folder(&case.root, "r").unwrap();
    assert!(same(&found, &case.dir()), "{found:?}");
    assert_eq!(folder(&case.root, "other"), None);
    // `aeon stop` looks there, else where it always did.
    let root = |id| crate::run::supervise::stop_root(&case.root, id, "logs".into());
    assert_eq!(root("r"), found);
    assert_eq!(root("other"), Path::new("logs"));
}

#[test]
fn spans_read_like_the_views() {
    let shown = [59, 60, 185, 2879, 2880, 10_000].map(|m| span(m * MIN));
    assert_eq!(shown, ["59m", "1h00m", "3h05m", "47h59m", "2d", "6d"]);
}

#[test]
fn a_living_run_tells_how_long_it_was_paused_and_its_processor_time() {
    let procs = [(WRAPPER, wrapper(-50)), root()];
    let case = Case::new("paused-for");
    case.write(&started());
    case.write(&still(1000, 1500));
    let told = |after: u64| {
        let run = case
            .log()
            .living(&machine(after, &procs))
            .expect("it lives");
        (run.paused_ms / MIN, run.cpu_ms)
    };
    assert_eq!(told(10 * MIN), (0, Some(7)));
    case.write(&[json!({"type": "signal", "ts": ts(T0 + 10 * MIN), "outcome": "paused"})]);
    // The pause of now counts up to the look.
    assert_eq!(told(10 * MIN).0, 0);
    assert_eq!(told(25 * MIN).0, 15);
    case.write(&[json!({"type": "signal", "ts": ts(T0 + 30 * MIN),
        "outcome": "resumed", "paused_ms": 20 * MIN})]);
    assert_eq!(told(50 * MIN).0, 20);
    // A wait before its command began was no pause of that.
    let waited = Case::new("waited-for");
    waited.write(&started());
    waited.write(&[json!({"type": "signal", "ts": ts(T0 + 5 * MIN),
        "outcome": "resumed", "paused_ms": 5 * MIN})]);
    let run = waited.log().living(&machine(9 * MIN, &procs)).unwrap();
    assert_eq!(run.paused_ms, 0);
}
