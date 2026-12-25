// SPDX-License-Identifier: BSD-3-Clause
//! A made-up tool, a made-up machine and made-up hands: nothing here starts
//! a process. The part of `aeon run` in it is the real one, on a run that has
//! no command.
use super::tools::{Store, TOOLS, Tool, Wake};
use super::*;
use crate::run::child::tests::req;
use crate::run::condition::Proc;
use crate::run::evaluate::Tail;
use crate::run::events::{EventCollector, ExtensionEvent, Observation};
use crate::run::inbox::Inbox;
use crate::run::policy::Policy;
use crate::run::{Asleep, Input, Run, log, record, watchdog};
use crate::scratch::test_dir;

/// A tool that no one has: `mocktool run [--json] [--model M] PROMPT`, which
/// goes on with `mocktool run ... resume SESSION WORD`.
static MOCK: &[Tool] = &[Tool {
    name: "Mock",
    programs: &["mocktool"],
    command: &["run"],
    headless: &[],
    plain: &["--json", "--no-session"],
    valued: &["--model"],
    many: &["--file"],
    session: &[],
    latest: &[],
    never: &["--no-session"],
    stdin: None,
    keys: &["session"],
    lines: &["session:"],
    wake: Wake::Words(&["resume"]),
    store: Some(Store::Below("sessions")),
    gone: &["no such session"],
    tried: "made up",
}];

/// What looks like a key, and is none.
const TOKEN: &str = "ghp_0123456789abcdefghijABCDEFGHIJ012345";

fn words(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_owned).collect()
}

fn tool(name: &str) -> &'static Tool {
    TOOLS.iter().find(|t| t.name == name).unwrap()
}

#[test]
fn a_command_line_goes_on_with_its_session_and_one_word() {
    let claude = tool("Claude Code");
    let line = claude
        .read(&words(
            "-p task --model m1 --output-format stream-json --verbose",
        ))
        .unwrap();
    assert_eq!(line.prompt.as_deref(), Some("task"));
    let again = claude.again(&line, "sess-1", "go on").unwrap();
    let want = "--model m1 --output-format stream-json --verbose --resume sess-1 -p";
    assert_eq!(again[..again.len() - 1], words(want));
    assert_eq!(again.last().unwrap(), "go on");
    // The command of a woken run sleeps and wakes the same way: the session
    // and the old word are not said twice.
    let second = claude.read(&again).unwrap();
    assert_eq!(second.session.as_deref(), Some("sess-1"));
    assert_eq!(claude.again(&second, "sess-1", "go on").unwrap(), again);

    let codex = tool("Codex");
    let line = codex.read(&words("exec --json -m gpt task")).unwrap();
    let again = codex.again(&line, "th-01", "go on").unwrap();
    assert_eq!(
        again,
        ["exec", "--json", "-m", "gpt", "resume", "th-01", "go on"]
    );
    let second = codex.read(&again).unwrap();
    assert_eq!(second.session.as_deref(), Some("th-01"));
    assert_eq!(codex.again(&second, "th-01", "go on").unwrap(), again);
}

#[test]
fn what_the_table_does_not_know_is_not_understood() {
    let claude = tool("Claude Code");
    let no = |tool: &Tool, line: &str| tool.read(&words(line)).unwrap_err();
    assert!(no(claude, "-p task --shiny").contains("the option --shiny"));
    assert!(no(claude, "task --model m").contains("a screen of its own"));
    assert!(no(claude, "-p task --no-session-persistence").contains("keeps no session"));
    assert!(no(claude, "-p --input-format stream-json").contains("cannot go on"));
    assert!(no(claude, "-p --input-format=stream-json").contains("cannot go on"));
    assert!(no(claude, "-p one two").contains("more than a prompt"));
    assert!(no(claude, "-p task --model").contains("no value"));
    let codex = tool("Codex");
    assert!(no(codex, "--json task").contains("is no `codex exec`"));
    assert!(no(codex, "exec --ephemeral task").contains("keeps no session"));
    // A prompt after an option with any number of values would be one of them.
    let line = MOCK[0].read(&words("run --file a b")).unwrap();
    assert_eq!(line.prompt, None);
    let open = MOCK[0].again(&line, "sess-1", "go on").unwrap_err();
    assert!(open.contains("any number of values"), "{open}");
}

#[test]
fn the_session_is_the_last_one_the_output_told() {
    let mock = &MOCK[0];
    let line = mock.read(&words("run resume sess-old task")).unwrap();
    assert_eq!(line.session.as_deref(), Some("sess-old"));
    let told = "hello\nsession: sess-0001\n{\"session\":\"sess-0002\"}\nbye\n";
    assert_eq!(mock.session(&line, told).as_deref(), Some("sess-0002"));
    assert_eq!(mock.session(&line, "bye\n").as_deref(), Some("sess-old"));
    // What is no number of a session is none: it would be taken for an option.
    let fresh = mock.read(&words("run task")).unwrap();
    assert_eq!(mock.session(&fresh, "session: --model\n"), None);
    assert_eq!(mock.session(&fresh, "nothing\n"), None);
}

#[test]
fn only_a_command_that_can_go_on_has_a_plan() {
    let args = |line: &str| words(line);
    let told = "session: sess-0001\n";
    let ok = plan(
        "/opt/bin/mocktool",
        &args("run task"),
        told,
        MOCK,
        &mut |_| None,
    )
    .unwrap();
    assert_eq!((ok.tool.name, ok.session.as_str()), ("Mock", "sess-0001"));
    let no = |program: &str, line: &str, output: &str| {
        plan(program, &args(line), output, MOCK, &mut |_| None).unwrap_err()
    };
    // A session the tool did not keep is none to go on with: the task is not
    // stopped for a wake that would find nothing.
    let home = test_dir("hibernate-plan-home");
    fs::create_dir_all(home.join("sessions")).unwrap();
    let mut asked = Vec::new();
    let mut at_home = |tool: &Tool| {
        asked.push(tool.name);
        Some(home.clone())
    };
    let lost = plan("mocktool", &args("run task"), told, MOCK, &mut at_home).unwrap_err();
    assert_eq!(
        lost,
        "runs on the session sess-0001, which Mock has not kept on this computer"
    );
    fs::write(home.join("sessions/sess-0001.jsonl"), "").unwrap();
    plan("mocktool", &args("run task"), told, MOCK, &mut at_home).unwrap();
    assert_eq!(asked, ["Mock", "Mock"]);
    let other = no("other-cli", "run task", "session: sess-0001\n");
    assert!(
        other.contains("runs other-cli") && other.contains("only for Mock"),
        "{other}"
    );
    let silent = no("mocktool.exe", "run task", "working\n");
    assert!(
        silent.contains("has not said which Mock session"),
        "{silent}"
    );
    // A secret on the command line would have to be kept in the file.
    let key = format!("run --api-key {TOKEN} task");
    let secret = no("mocktool", &key, "session: sess-0001\n");
    assert!(secret.contains("secret"), "{secret}");
    let never = no("mocktool", "run --no-session task", "session: sess-0001\n");
    assert!(never.contains("keeps no session"), "{never}");
}

#[test]
fn a_tool_is_asked_for_a_session_by_its_file_alone() {
    let home = test_dir("hibernate-knows");
    let mock = &MOCK[0];
    // Without its folder nothing is known.
    assert_eq!(mock.knows(Some(&home), "sess-0001"), None);
    assert_eq!(mock.knows(None, "sess-0001"), None);
    let day = home.join("sessions/2026/12");
    fs::create_dir_all(&day).unwrap();
    assert_eq!(mock.knows(Some(&home), "sess-0001"), Some(false));
    fs::write(day.join("rollout-sess-0001.jsonl"), "").unwrap();
    assert_eq!(mock.knows(Some(&home), "sess-0001"), Some(true));
    assert_eq!(mock.knows(Some(&home), "sess-0002"), Some(false));
    let each = Tool {
        store: Some(Store::Each("projects")),
        ..MOCK[0]
    };
    fs::create_dir_all(home.join("projects/one")).unwrap();
    assert_eq!(each.knows(Some(&home), "sess-0001"), Some(false));
    fs::write(home.join("projects/one/sess-0001.jsonl"), "").unwrap();
    assert_eq!(each.knows(Some(&home), "sess-0001"), Some(true));
    assert!(mock.says_gone("Error: No such session: sess-0001"));
    assert!(mock.says_gone("error: session not found"));
    assert!(!mock.says_gone("error: the model is busy"));
}

#[test]
fn the_table_names_what_each_tool_was_tried_on() {
    let rows = super::tools::table(TOOLS);
    assert_eq!(rows[0], "Tool | Runs as | Goes on with | Tried on");
    assert_eq!(rows.len(), TOOLS.len() + 1);
    assert_eq!(
        rows[1],
        "Claude Code | claude -p | --resume SESSION | not tried"
    );
    assert_eq!(rows[2], "Codex | codex exec | resume SESSION | not tried");
    // The manual has the same rows.
    let manual = include_str!("../../../docs/manual/runs.md");
    for row in &rows[1..] {
        assert!(
            manual.contains(&format!("| {row} |")),
            "the manual lacks: {row}"
        );
    }
}

#[test]
fn the_words_of_the_commands() {
    let parse = |wake: bool, line: &str| Command::parse(wake, &words(line));
    let sleep = |line: &str| parse(false, line).unwrap();
    let name = |n: &str| Who::Name(n.into());
    assert_eq!(sleep("r1").ask, Ask::Sleep(None, false));
    assert_eq!(sleep("T7::Site").who, name("T7::Site"));
    assert_eq!(sleep("T7 2h").ask, Ask::Sleep(Some(7_200_000), false));
    assert_eq!(sleep("--agent Tester 30m").who, Who::Agent("Tester".into()));
    assert_eq!(sleep("--all --dry-run").ask, Ask::Sleep(None, true));
    assert_eq!(sleep("--all --json").who, Who::All);
    assert_eq!(sleep("r1 --trim").ask, Ask::Trim);
    assert_eq!(sleep("--list").ask, Ask::List);
    assert_eq!(sleep("--tools").ask, Ask::Tools);
    assert_eq!(parse(true, "r1").unwrap().ask, Ask::Wake);
    assert_eq!(parse(true, "--all").unwrap().who, Who::All);
    // Nothing is stopped or started without a word on what.
    for wrong in [
        "",
        "--json",
        "r1 r2",
        "--all --trim",
        "--trim",
        "--list r1",
        "--list 2h",
    ] {
        assert_eq!(parse(false, wrong), None, "{wrong}");
    }
    for wrong in [
        "",
        "r1 --trim",
        "r1 2h",
        "--list",
        "r1 --dry-run",
        "--agent",
    ] {
        assert_eq!(parse(true, wrong), None, "{wrong}");
    }
    // What only reads may be asked while the actions are off.
    assert!(sleep("--list").reads() && sleep("--tools").reads() && sleep("r1 --dry-run").reads());
    assert!(!sleep("r1").reads() && !sleep("r1 --trim").reads());
    assert!(!parse(true, "r1").unwrap().reads());
}

#[test]
fn the_word_to_go_on_names_the_builds_that_were_stopped() {
    let procs = [
        (10, 1, "mocktool run task".to_owned()),
        (11, 10, "sh -c 'cargo build'".to_owned()),
        (12, 11, r"C:\tools\cargo.exe build --release".to_owned()),
        (13, 12, "rustc --crate-name aeon src/lib.rs".to_owned()),
        (14, 10, "make -j4 all".to_owned()),
        (15, 10, format!("cargo login {TOKEN}")),
    ];
    let running = running(&procs, 10);
    // The compiler a build started is the build's; a line with a secret is
    // not kept.
    assert_eq!(
        running,
        [r"C:\tools\cargo.exe build --release", "make -j4 all"]
    );
    let word = word(&running);
    assert!(
        word.contains(r"`C:\tools\cargo.exe build --release`; `make -j4 all`"),
        "{word}"
    );
    assert!(
        word.contains("stopped half-way") && word.ends_with("Go on with the task where you were.")
    );
    let one = super::word(&running[..1]);
    assert!(
        one.contains("This command was running and was stopped half-way: `C:"),
        "{one}"
    );
    assert!(!super::word(&[]).contains("half-way"));
}

#[test]
fn a_sleeper_is_kept_through_a_restart_and_taken_by_one() {
    let state = test_dir("hibernate-file");
    let s = Sleeper {
        run: "r1".into(),
        task: "T7".into(),
        since: 5,
        place: 2,
        ..Sleeper::default()
    };
    let first = Sleeper {
        run: "r0".into(),
        place: 1,
        ..Sleeper::default()
    };
    keep(&state, s.clone()).unwrap();
    keep(&state, first).unwrap();
    // In the order the tasks first started: the place in the queue.
    let runs: Vec<_> = all(&state).unwrap().into_iter().map(|s| s.run).collect();
    assert_eq!(runs, ["r0", "r1"]);
    assert!(sleeps(&state, "r1") && !sleeps(&state, "r2"));
    let lives = |_: Id| true;
    let (one, two) = ((100, 1), (200, 2));
    assert_eq!(
        claim(&state, "r1", one, "boot-1", lives)
            .unwrap()
            .unwrap()
            .run,
        "r1"
    );
    // Another Aeon of the same start of the machine does not take it too.
    assert_eq!(claim(&state, "r1", two, "boot-1", lives).unwrap(), None);
    // After a restart the one that took it is gone, whatever has its number.
    let taken = claim(&state, "r1", two, "boot-2", lives).unwrap().unwrap();
    assert_eq!((taken.waking, taken.boot.as_str()), (Some(two), "boot-2"));
    // A wake that did not come about leaves it asleep, and says why.
    release(&state, "r1", one, "not mine").unwrap();
    assert_eq!(sleeper(&state, "r1").unwrap().waking, Some(two));
    release(&state, "r1", two, "cannot start mocktool").unwrap();
    let left = sleeper(&state, "r1").unwrap();
    assert_eq!(
        (left.waking, left.error.as_deref()),
        (None, Some("cannot start mocktool"))
    );
    assert_eq!(claim(&state, "r9", one, "boot-2", lives).unwrap(), None);
    forget(&state, "r1").unwrap();
    forget(&state, "r0").unwrap();
    assert!(!state.join(FILE).exists());
}

const MB: u64 = 1024 * 1024;

fn proc(parent: u32, name: &str, mb: u64, stopped: bool) -> Proc {
    Proc {
        parent,
        start: 7,
        name: name.to_owned(),
        bytes: mb * MB,
        stopped,
        ..Proc::default()
    }
}

/// A machine with an Aeon that looks (1), an `aeon run` (`wrapper`) and
/// below it an agent with a build.
fn machine(wrapper: u32, stopped: bool) -> Machine {
    let procs = [
        (1, proc(0, "aeon", 20, false)),
        (wrapper, proc(0, "aeon", 6, false)),
        (100, proc(wrapper, "mocktool", 800, stopped)),
        (101, proc(100, "cargo", 300, stopped)),
        (102, proc(101, "rustc", 100, stopped)),
    ];
    Machine {
        own: 1,
        id: "boot-1".into(),
        procs: procs.into_iter().collect(),
        ..Machine::default()
    }
}

fn living(dir: &Path, m: &Machine, wrapper: u32) -> Living {
    let member = |pid: u32| {
        let p = &m.procs[&pid];
        let mut member = Member::outside(pid, p.start, &p.name, Some(p.bytes));
        member.parent = p.parent;
        member
    };
    Living {
        run: "r1".into(),
        task: "T7".into(),
        agent: "Tester".into(),
        dir: dir.to_owned(),
        wrapper,
        members: [100, 101, 102].map(member).into(),
        ..Living::default()
    }
}

/// What the Aeon does that is started to wake the run of this name.
type Start<'f> = dyn FnMut(&str) -> io::Result<()> + 'f;

/// The system, made up. `step` is what happens meanwhile each time the
/// command waits, `start` what the Aeon does that is started to wake a run.
struct Fake<'f> {
    machines: Vec<Machine>,
    living: Vec<Living>,
    step: Box<dyn FnMut() + 'f>,
    start: Box<Start<'f>>,
    started: Vec<(String, bool)>,
    wakes: bool,
    home: Option<PathBuf>,
    /// The processes that are frozen with their group.
    frozen: Vec<u32>,
    trimmed: Vec<Vec<Id>>,
    published: Vec<String>,
    waited: Duration,
}

impl Fake<'_> {
    fn new(machines: Vec<Machine>, living: Vec<Living>) -> Self {
        Self {
            machines,
            living,
            step: Box::new(|| {}),
            start: Box::new(|_| Ok(())),
            started: Vec::new(),
            wakes: false,
            home: None,
            frozen: Vec::new(),
            trimmed: Vec::new(),
            published: Vec::new(),
            waited: Duration::ZERO,
        }
    }
}

impl Hands for Fake<'_> {
    fn tools(&self) -> &'static [Tool] {
        MOCK
    }
    fn machine(&mut self) -> io::Result<Machine> {
        match self.machines.len() {
            0 => Err(io::Error::other("no machine")),
            1 => Ok(self.machines[0].clone()),
            _ => Ok(self.machines.remove(0)),
        }
    }
    fn living(&mut self, _: &Path, _: &Machine) -> io::Result<Vec<Living>> {
        Ok(self.living.clone())
    }
    fn waker(&mut self, run: &str, due: bool) -> io::Result<()> {
        self.started.push((run.to_owned(), due));
        (self.start)(run)
    }
    /// Every Aeon that took a task lives here.
    fn wakes(&mut self, s: &Sleeper) -> bool {
        self.wakes || s.waking.is_some()
    }
    fn frozen(&mut self, pids: &[u32]) -> BTreeSet<u32> {
        let held = pids.iter().filter(|pid| self.frozen.contains(pid));
        held.copied().collect()
    }
    fn trim(&mut self, procs: &[Id]) -> io::Result<&'static str> {
        self.trimmed.push(procs.to_vec());
        // What the system does: the processes hold less afterwards.
        for m in &mut self.machines {
            for (pid, _) in procs {
                m.procs.get_mut(pid).unwrap().bytes = MB;
            }
        }
        Ok("its memory was asked out of RAM")
    }
    fn home(&mut self, _: &Tool) -> Option<PathBuf> {
        self.home.clone()
    }
    fn publish(&mut self, _: &Path, s: &Sleeper, _: &Value, why: &str) {
        self.published.push(format!("{}: {why}", s.run));
    }
    fn now(&mut self) -> u64 {
        condition::clock()
    }
    fn wait(&mut self) -> Duration {
        (self.step)();
        self.waited += Duration::from_millis(100);
        self.waited
    }
}

fn ask(line: &str, wake: bool) -> Command {
    Command::parse(wake, &words(line)).unwrap()
}

fn carry_out(command: &Command, state: &Path, hands: &mut Fake) -> Vec<String> {
    let mut heard = Vec::new();
    let lines = command.run(state, hands, &mut |line| heard.push(line.to_owned()));
    let lines = lines.unwrap();
    // Each line is said as it comes: what a task holds before it is stopped.
    assert_eq!(heard, lines);
    lines
}

/// The rows of a run log, by their type.
fn rows(dir: &Path) -> Vec<Value> {
    let text = fs::read_to_string(dir.join("actions.jsonl")).unwrap();
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn kinds(dir: &Path) -> Vec<String> {
    let kind = |row: &Value| row["type"].as_str().unwrap().to_owned();
    rows(dir).iter().map(kind).collect()
}

fn state_of(dir: &Path) -> (&'static str, Option<u64>) {
    let mut tail = Tail::default();
    tail.read(dir, &Policy::default()).unwrap();
    (tail.run.state(condition::clock()), tail.run.duration)
}

/// The request of a made-up task: `mocktool run --model m1 task`.
fn request_in(state: &Path) -> RunRequest {
    let mut req = req(Input::Null);
    req.run_id = "r1".into();
    req.task = "T7".into();
    req.agent = "Tester".into();
    req.program = "mocktool".into();
    req.args = ["run", "--model", "m1", "task"].map(Into::into).into();
    req.log_dir = state.join("logs");
    req.timeout = Some(Duration::from_secs(3600));
    fs::create_dir_all(state.join("work")).unwrap();
    req
}

const CALL: &str = r#""status":"success","tokens_in":5,"tokens_out":7"#;

/// What the events hear of a run.
#[derive(Default)]
struct Heard(Vec<&'static str>);

impl EventCollector for Heard {
    fn paused(&mut self, paused: bool) {
        self.0.push(if paused { "paused" } else { "resumed" });
    }
    fn woken(&mut self) {
        self.0.push("woken");
    }
    fn poll(&mut self, _: &Observation) -> Vec<ExtensionEvent> {
        Vec::new()
    }
}

#[test]
fn a_task_sleeps_and_goes_on_as_the_same_run() {
    let state = test_dir("hibernate-flow");
    let mut req = request_in(&state);
    req.stop_on_tui = true;
    let (work, logs) = (state.join("work"), state.join("logs"));
    fs::write(work.join("old.txt"), "as it was").unwrap();
    let task = json!({"id": "T7", "status": {"state": "working"}});
    let carried = Carried {
        a2a: task.clone(),
        woken: None,
    };
    let mut evidence = |_: &mut Value| {};
    let mut hooks = Heard::default();
    let inbox = Inbox::new();
    let mut run = Run::open(
        &req,
        &mut hooks,
        &work,
        &state,
        &mut evidence,
        inbox,
        Some(&carried),
    )
    .unwrap();
    let control = run.control;
    run.look_at_files();
    let files_before = run.files.before.clone().unwrap();
    assert_eq!(files_before.len(), 1);
    run.begin("none", control).unwrap();
    run.actions.line("model_call", CALL).unwrap();
    fs::write(logs.join("stdout.log"), "session: sess-0001\nworking\n").unwrap();
    // What it changes before its sleep.
    fs::write(work.join("new.txt"), "its work").unwrap();
    let ticket = pause::Ticket::new(&state, &req).unwrap();

    let own = std::process::id();
    let before = machine(own, false);
    let after = Machine {
        procs: [(1, proc(0, "aeon", 20, false))].into(),
        ..before.clone()
    };
    let mut hands = Fake::new(
        vec![before.clone(), after],
        vec![living(&logs, &before, own)],
    );
    // Tasks before this one took their time: this one has its own.
    hands.waited = Duration::from_secs(500);
    // The `aeon run` of the task: it sees the request and ends its tree,
    // which takes it off the board. Only then, at the next look, has it kept
    // what it takes to go on: who asked waits for that, and does not take a
    // run without an end for one that ended by itself.
    let mut carrier = Some((run, ticket));
    let mut falling = None;
    hands.step = Box::new(move || {
        if let Some((run, ticket)) = carrier.take() {
            let (pending, sleep) = ticket.asked(false, condition::clock()).unwrap();
            assert!(pending.is_none());
            falling = Some((run, sleep.expect("its `aeon run` is asked")));
            drop(ticket);
            return;
        }
        let Some((mut run, hold)) = falling.take() else {
            return;
        };
        let text = |s: &std::ffi::OsString| s.to_string_lossy().into_owned();
        let args: Vec<_> = run.req.args.iter().map(text).collect();
        let plan = plan("mocktool", &args, &output(&run.logs), MOCK, &mut |_| None).unwrap();
        let asleep = Asleep {
            plan,
            until: hold.until,
            running: vec!["cargo build --release".into()],
        };
        run.fall_asleep(asleep).unwrap();
        assert!(run.outcome.asleep);
        assert_eq!(run.outcome.exit_code, EXIT);
    });
    let lines = carry_out(&ask("T7", false), &state, &mut hands);
    drop(hands);
    assert_eq!(lines.len(), 2, "{lines:?}");
    // Before anything stops: what it holds, as measured.
    assert_eq!(
        lines[0],
        "T7 by Tester: holds 1.2 GB: the agent 800 MB, its builds 400 MB, its aeon run 6.0 MB in 4 processes. It can go on later with Mock session sess-0001"
    );
    // After it: what did come free.
    let done = "T7 by Tester: asleep. 1.2 GB came free: no process of it is left. `aeon wake r1` lets it go on";
    assert_eq!(lines[1], done);

    // The run has no end and no second start: it sleeps.
    assert_eq!(
        kinds(&logs),
        ["start", "model_call", "resources", "hibernated"]
    );
    assert_eq!(state_of(&logs), ("hibernated", None));
    let ledger = fs::read_to_string(logs.join("ledger.jsonl")).unwrap();
    assert!(
        ledger
            .lines()
            .last()
            .unwrap()
            .contains(r#""event":"hibernated""#),
        "{ledger}"
    );
    assert!(record::load(&logs).is_none());
    // It is no run that lives, and none that was lost, also after a restart.
    let restarted = Machine {
        id: "boot-2".into(),
        procs: BTreeMap::new(),
        ..before.clone()
    };
    for m in [&before, &restarted] {
        assert_eq!(condition::living(&logs, m).unwrap(), None);
        assert_eq!(condition::lost(&logs, m).unwrap(), None);
    }

    // What is kept: the session, the folder, the arguments, the limits, the
    // time used and the place in the queue.
    let kept = all(&state).unwrap();
    assert_eq!(kept.len(), 1);
    let s = &kept[0];
    assert_eq!(
        (s.run.as_str(), s.tool.as_str(), s.session.as_str()),
        ("r1", "Mock", "sess-0001")
    );
    assert_eq!(
        (&s.cwd, &s.log, s.program.as_str()),
        (&work, &logs, "mocktool")
    );
    assert_eq!(s.args, ["run", "--model", "m1", "task"]);
    assert_eq!(
        (s.role.as_str(), s.size.as_str()),
        (req.limits.role, req.limits.size)
    );
    assert_eq!(
        (s.sleeps, &s.running),
        (1, &vec!["cargo build --release".to_owned()])
    );
    assert_eq!(s.a2a, task);
    let left = s.timeout_left_ms.unwrap();
    assert!(left <= 3_600_000 && left > 3_500_000, "{left}");
    assert!(s.place > 0 && s.place <= s.since);
    let listed = carry_out(
        &ask("--list", false),
        &state,
        &mut Fake::new(vec![], vec![]),
    );
    assert!(
        listed[0].starts_with("r1: T7 by Tester, asleep for "),
        "{listed:?}"
    );
    assert!(listed[0].contains("Mock session sess-0001"), "{listed:?}");
    let again = carry_out(
        &ask("r1", false),
        &state,
        &mut Fake::new(vec![before], vec![]),
    );
    assert_eq!(again, ["The run or task r1 sleeps already"]);

    // The wake: the same command on that session, with a word to go on that
    // names the command that was running, and the time that was left.
    let now = s.since + 60_000;
    let (task, req, woken) = request(s, now, MOCK).unwrap();
    assert_eq!(task.id, "T7");
    assert_eq!((req.run_id.as_str(), &req.log_dir), ("r1", &logs));
    let args: Vec<_> = req
        .args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        args[..6],
        [
            "run",
            "--model",
            "m1",
            "resume",
            "sess-0001",
            &word(&s.running)
        ]
    );
    assert_eq!(args.len(), 6);
    assert!(args[5].contains("`cargo build --release`"));
    assert_eq!(req.timeout, Some(Duration::from_millis(left)));
    // It is still stopped when it opens a screen of its own.
    assert!(req.stop_on_tui);
    assert_eq!(
        (woken.slept_ms, woken.used_ms, woken.sleeps),
        (60_000, s.used_ms, 1)
    );
    let used = s.used_ms;
    let carried = Carried {
        a2a: s.a2a.clone(),
        woken: Some(woken),
    };
    let mut hooks = Heard::default();
    // An Aeon that ends before it has said that it carries the run leaves it
    // asleep: no end, no row.
    let inbox = Inbox::new();
    let failed = Run::open(
        &req,
        &mut hooks,
        &work,
        &state,
        &mut evidence,
        inbox,
        Some(&carried),
    )
    .unwrap();
    let why = failed.never_started().err().unwrap().to_string();
    assert!(why.contains("it sleeps on"), "{why}");
    assert_eq!(kinds(&logs).last().unwrap(), "hibernated");
    assert!(sleeps(&state, "r1"));

    let inbox = Inbox::new();
    let mut run = Run::open(
        &req,
        &mut hooks,
        &work,
        &state,
        &mut evidence,
        inbox,
        Some(&carried),
    )
    .unwrap();
    let control = run.control;
    // What it changed before its sleep is still change of the run: the
    // files are compared with those from before its start.
    run.look_at_files();
    assert_eq!(run.files.before.as_ref(), Some(&files_before));
    assert_eq!(watchdog::files(&work, &logs).unwrap().len(), 2);
    run.begin("none", control).unwrap();
    assert!(!sleeps(&state, "r1"));
    assert_eq!(state_of(&logs).0, "running");
    run.actions.line("model_call", CALL).unwrap();
    run.actions.exit_code = Some(0);
    let whole = run.used() + 2_000;
    run.actions.close_with(whole).unwrap();
    drop(run);
    assert_eq!(hooks.0, ["woken"]);

    // One run with one start and one end; its time is that of both parts
    // without the sleep, and the tokens of both parts add up.
    let kinds = kinds(&logs);
    let count = |kind: &str| kinds.iter().filter(|k| *k == kind).count();
    assert_eq!(
        (
            count("start"),
            count("hibernated"),
            count("woken"),
            count("end")
        ),
        (1, 1, 1, 1)
    );
    assert_eq!(whole, used + 2_000);
    let (state_now, duration) = state_of(&logs);
    assert_eq!(duration, Some(whole));
    assert_ne!(state_now, "hibernated");
    let sum = log::summarize(&logs, &[]).unwrap();
    assert_eq!((sum.duration_ms, sum.exit_code), (Some(whole), Some(0)));
    assert_eq!(sum.models.model_calls, 2);
    assert_eq!(
        (sum.models.tokens_in, sum.models.tokens_out),
        (Some(10), Some(14))
    );
}

#[test]
fn the_clocks_of_a_run_stand_still_while_it_sleeps() {
    let dir = test_dir("hibernate-clocks");
    let stamp = |time: &str| format!("2026-01-01T{time}.000Z");
    let at = |time: &str| log::millis(&stamp(time)).unwrap();
    let row = |kind: &str, time: &str| {
        json!({"schema": 1, "type": kind, "run_id": "r1", "agent": "Tester", "task": "T7",
            "ts": stamp(time)})
    };
    let write = |rows: &[Value]| {
        let text: String = rows.iter().map(|row| format!("{row}\n")).collect();
        fs::write(dir.join("actions.jsonl"), text).unwrap();
    };
    let read = |now: &str| {
        let (mut tail, p) = (Tail::default(), Policy::default());
        tail.read(&dir, &p).unwrap();
        let quotas = crate::run::policy::Quotas::default();
        tail.row(&dir, &p, &quotas, at(now)).unwrap().unwrap()
    };
    let mut rows = vec![row("start", "00:00:00"), row("hibernated", "00:10:00")];
    write(&rows);
    // Ten minutes of run, however long it sleeps.
    for now in ["01:00:00", "09:00:00"] {
        let is = read(now);
        assert_eq!(
            (&is["state"], &is["elapsed_ms"]),
            (&json!("hibernated"), &json!(600_000))
        );
    }
    assert_eq!(read("01:00:00")["slept_ms"], 3_000_000);
    // The Aeon that wakes it may wait for a pause to end: it sleeps on.
    rows.push(row("waiting", "02:00:00"));
    write(&rows);
    assert_eq!(read("02:05:00")["state"], "hibernated");
    rows.push(row("woken", "02:10:00"));
    write(&rows);
    let is = read("02:15:00");
    assert_ne!(is["state"], "hibernated");
    assert_eq!(
        (&is["elapsed_ms"], &is["slept_ms"]),
        (&json!(900_000), &json!(7_200_000))
    );
    // Right after the wake it is not silent for the time it ran before; it
    // is once it says nothing for as long as the limit.
    let silent = |now: &str| {
        let p = Policy {
            idle_minutes: Some(5),
            ..Policy::default()
        };
        let mut tail = Tail::default();
        tail.read(&dir, &p).unwrap();
        let quotas = crate::run::policy::Quotas::default();
        let row = tail.row(&dir, &p, &quotas, at(now)).unwrap().unwrap();
        row["flags"]
            .as_array()
            .unwrap()
            .contains(&json!("no_output"))
    };
    assert!(!silent("02:12:00"));
    assert!(silent("02:16:00"));
    // A second sleep adds to the first.
    rows.push(row("hibernated", "02:20:00"));
    rows.push(row("woken", "03:20:00"));
    write(&rows);
    let is = read("03:25:00");
    assert_eq!(
        (&is["elapsed_ms"], &is["slept_ms"]),
        (&json!(1_500_000), &json!(10_800_000))
    );
    // A run that never slept says nothing of a sleep.
    write(&rows[..1]);
    assert!(read("00:05:00").get("slept_ms").is_none());
}

/// A sleeper with a log that says so, as an `aeon run` left them.
fn asleep(state: &Path) -> Sleeper {
    let logs = state.join("logs");
    fs::create_dir_all(&logs).unwrap();
    let row = |kind: &str, at: &str| {
        json!({"schema": 1, "type": kind, "run_id": "r1", "agent": "Tester", "task": "T7",
            "argv": ["mocktool", "run", "task"], "ts": format!("2026-01-01T00:{at}.000Z")})
    };
    let text = format!(
        "{}\n{}\n",
        row("start", "00:00"),
        row("hibernated", "10:00")
    );
    fs::write(logs.join("actions.jsonl"), text).unwrap();
    let s = Sleeper {
        run: "r1".into(),
        task: "T7".into(),
        agent: "Tester".into(),
        tool: "Mock".into(),
        session: "sess-0001".into(),
        cwd: state.join("work"),
        log: logs,
        program: "mocktool".into(),
        args: words("run task"),
        role: "coder".into(),
        a2a: json!({"id": "T7"}),
        used_ms: 600_000,
        since: condition::clock() - 5_000,
        sleeps: 1,
        ..Sleeper::default()
    };
    keep(state, s.clone()).unwrap();
    s
}

#[test]
fn a_wake_says_what_came_of_it() {
    let state = test_dir("hibernate-wake");
    let s = asleep(&state);
    let none = Fake::new(vec![], vec![]);

    // The Aeon that was started could not start the tool: the task sleeps on.
    let mut hands = Fake::new(vec![], vec![]);
    hands.start = Box::new(|run| {
        let own = (77, 1);
        claim(&state, run, own, "boot-1", |_| true)?.unwrap();
        release(&state, run, own, "cannot start mocktool: not found")
    });
    let lines = carry_out(&ask("T7", true), &state, &mut hands);
    assert_eq!(
        lines,
        ["T7 by Tester: could not wake it: cannot start mocktool: not found. It sleeps on"]
    );
    assert_eq!(hands.started, [("r1".to_owned(), false)]);
    drop(hands);
    assert_eq!(
        sleeper(&state, "r1").unwrap().error.as_deref(),
        Some("cannot start mocktool: not found")
    );
    assert_eq!(kinds(&s.log), ["start", "hibernated"]);

    // No Aeon could be started at all.
    let mut hands = Fake::new(vec![], vec![]);
    hands.start = Box::new(|_| Err(io::Error::other("this Aeon starts no program")));
    let lines = carry_out(&ask("--all", true), &state, &mut hands);
    assert_eq!(
        lines,
        ["T7 by Tester: could not wake it: this Aeon starts no program"]
    );
    drop(hands);
    // Why an earlier wake failed is not said of the next one.
    assert_eq!(sleeper(&state, "r1").unwrap().error, None);

    // Another one wakes it already: this one starts nothing.
    let mut hands = Fake::new(vec![], vec![]);
    hands.wakes = true;
    let lines = carry_out(&ask("r1", true), &state, &mut hands);
    assert_eq!(lines, ["T7 by Tester: another Aeon wakes it already"]);
    assert!(hands.started.is_empty());
    drop(hands);

    // It was woken: the Aeon that was started takes it, and a moment later
    // its `aeon run` says that it goes on. The task has that moment, however
    // long the tasks before it took.
    let mut hands = Fake::new(vec![], vec![]);
    hands.waited = Duration::from_secs(500);
    hands.start = Box::new(|run| claim(&state, run, (77, 1), "boot-1", |_| true).map(|_| ()));
    let mut looks = 0;
    hands.step = Box::new(|| {
        looks += 1;
        if looks == 4 {
            forget(&state, "r1").unwrap();
        }
    });
    let lines = carry_out(&ask("--agent tester", true), &state, &mut hands);
    assert!(
        lines[0].starts_with("T7 by Tester: woken after "),
        "{lines:?}"
    );
    assert!(
        lines[0].ends_with("with Mock session sess-0001"),
        "{lines:?}"
    );
    drop(hands);
    drop(none);
    let nobody = carry_out(&ask("T7", true), &state, &mut Fake::new(vec![], vec![]));
    assert_eq!(nobody, ["could not: no run or task T7 sleeps"]);

    // A run that got its end while it was listed, as one that was given up
    // for lost, has nothing to go on with: nothing is started for it.
    let s = asleep(&state);
    let end = json!({"type": "end", "run_id": "r1", "exit_code": null, "duration_ms": 1,
        "timed_out": false, "stopped": true});
    condition::append(&s.log, &[end]).unwrap();
    let mut hands = Fake::new(vec![], vec![]);
    let lines = carry_out(&ask("r1", true), &state, &mut hands);
    assert_eq!(
        lines,
        [
            "T7 by Tester: could not wake it: the log of its run r1 says that it has ended. It is listed no more"
        ]
    );
    assert!(hands.started.is_empty());
    assert!(all(&state).unwrap().is_empty());
}

#[test]
fn a_task_that_an_aeon_took_to_wake_it_is_not_closed_by_another() {
    let state = test_dir("hibernate-close");
    // As the one who stops it read the list: nobody wakes the task.
    let s = asleep(&state);
    // Meanwhile an Aeon took it to wake it.
    let waker = (77, 1);
    claim(&state, "r1", waker, "boot-1", |_| true)
        .unwrap()
        .unwrap();
    let mut hands = Fake::new(vec![], vec![]);
    let by = ("aeon stop", "asleep");
    let close = |hands: &mut Fake| close(&state, &s, by, "stopped while it slept", hands);
    assert!(!close(&mut hands).unwrap());
    assert_eq!(kinds(&s.log), ["start", "hibernated"]);
    assert!(sleeps(&state, "r1") && hands.published.is_empty());
    // That wake did not come about: now it is closed, and by one only.
    release(&state, "r1", waker, "cannot start mocktool").unwrap();
    assert!(close(&mut hands).unwrap());
    assert!(!close(&mut hands).unwrap());
    assert_eq!(kinds(&s.log), ["start", "hibernated", "stop", "end"]);
    assert_eq!(hands.published.len(), 1);
    assert!(!sleeps(&state, "r1"));
}

#[test]
fn a_task_that_could_not_be_kept_ends_as_stopped_not_as_failed() {
    let state = test_dir("hibernate-not-kept");
    let req = request_in(&state);
    let (work, logs) = (state.join("work"), state.join("logs"));
    let carried = Carried {
        a2a: json!({"id": "T7"}),
        woken: None,
    };
    let (mut hooks, mut evidence) = ((), |_: &mut Value| {});
    let inbox = Inbox::new();
    let mut run = Run::open(
        &req,
        &mut hooks,
        &work,
        &state,
        &mut evidence,
        inbox,
        Some(&carried),
    )
    .unwrap();
    let control = run.control;
    run.begin("none", control).unwrap();
    let told = "session: sess-0001\n";
    let plan = plan("mocktool", &words("run task"), told, MOCK, &mut |_| None).unwrap();
    // Its tree has ended for the sleep, and now the list cannot be written:
    // a folder is where its file belongs.
    fs::create_dir_all(state.join(FILE)).unwrap();
    let asleep = Asleep {
        plan,
        until: None,
        running: Vec::new(),
    };
    assert!(!run.kept_asleep(asleep));
    assert!(run.outcome.stopped && !run.outcome.asleep);
    let why = run.files.gone.clone().unwrap();
    assert!(
        why.contains("could not be kept") && why.ends_with("the task needs a new start"),
        "{why}"
    );
    // Its run gets the end of one that was stopped.
    run.actions.stopped = run.outcome.stopped;
    run.actions.close_with(1).unwrap();
    drop(run);
    assert_eq!(kinds(&logs).last().unwrap(), "end");
    assert_eq!(state_of(&logs).0, "stopped");
    fs::remove_dir(state.join(FILE)).unwrap();
    assert!(!sleeps(&state, "r1"));
}

#[test]
fn a_session_its_tool_no_longer_knows_needs_a_new_start() {
    let state = test_dir("hibernate-gone");
    let s = asleep(&state);
    let home = state.join("home");
    fs::create_dir_all(home.join("sessions")).unwrap();
    // The tool has the session: the task is woken.
    fs::write(home.join("sessions/sess-0001.jsonl"), "").unwrap();
    let mut hands = Fake::new(vec![], vec![]);
    hands.home = Some(home.clone());
    hands.start = Box::new(|_| Err(io::Error::other("started")));
    let lines = carry_out(&ask("r1", true), &state, &mut hands);
    assert_eq!(lines, ["T7 by Tester: could not wake it: started"]);
    drop(hands);

    // The tool has it no more: nothing is started, and the run is closed as
    // stopped, not as failed.
    fs::remove_file(home.join("sessions/sess-0001.jsonl")).unwrap();
    let mut hands = Fake::new(vec![], vec![]);
    hands.home = Some(home);
    let lines = carry_out(&ask("r1", true), &state, &mut hands);
    assert_eq!(
        lines,
        [
            "T7 by Tester: could not wake it: Mock no longer knows its session sess-0001. It needs a new start; the run r1 is closed as stopped, not as failed"
        ]
    );
    assert!(hands.started.is_empty());
    let why = "Mock no longer knows the session sess-0001: the task needs a new start";
    assert_eq!(hands.published, [format!("r1: {why}")]);
    assert!(all(&state).unwrap().is_empty());
    assert_eq!(kinds(&s.log), ["start", "hibernated", "stop", "end"]);
    let rows = rows(&s.log);
    assert_eq!(rows[2]["requested_by"], "aeon wake");
    assert_eq!(rows[2]["outcome"], "session_gone");
    assert_eq!(
        (&rows[3]["stopped"], &rows[3]["exit_code"]),
        (&json!(true), &Value::Null)
    );
    // Its time is the time it ran, not the time it slept.
    assert_eq!(state_of(&s.log), ("stopped", Some(600_000)));
    let record = record::load(&s.log).unwrap();
    assert_eq!(
        (&record["cause"], &record["cause_line"]),
        (&json!("stopped"), &json!(why))
    );
    // A second wake finds nothing to close twice.
    let lines = carry_out(&ask("r1", true), &state, &mut hands);
    assert_eq!(lines, ["could not: no run or task r1 sleeps"]);
}

#[test]
fn a_woken_tool_that_says_the_session_is_gone_was_stopped_not_failed() {
    let state = test_dir("hibernate-said-gone");
    let mut s = asleep(&state);
    s.tool = "Claude Code".into();
    s.program = "claude".into();
    s.args = words("-p task");
    s.role = crate::run::watchdog::Limits::default().role.into();
    s.size = crate::run::watchdog::Limits::default().size.into();
    fs::create_dir_all(&s.cwd).unwrap();
    let (_, req, woken) = request(&s, s.since + 1_000, TOOLS).unwrap();
    let carried = Carried {
        a2a: s.a2a.clone(),
        woken: Some(woken),
    };
    let (mut hooks, mut evidence) = ((), |_: &mut Value| {});
    let open = |hooks, evidence| {
        let inbox = Inbox::new();
        Run::open(&req, hooks, &s.cwd, &state, evidence, inbox, Some(&carried)).unwrap()
    };
    let mut run = open(&mut hooks, &mut evidence);
    // The hard cap of its watchdog has less left: the ten minutes it ran
    // before its sleep.
    let told = |limits: watchdog::Limits| format!("{limits:?}");
    assert_eq!(told(run.dog.limits), told(req.limits.after(600_000)));
    assert_ne!(told(run.dog.limits), told(req.limits));
    let control = run.control;
    run.begin("none", control).unwrap();
    // What it printed before its sleep is not what it says now.
    fs::write(s.log.join("stdout.log"), "No conversation found: old\n").unwrap();
    run.grown = [27, 0];
    fs::write(s.log.join("stderr.log"), "Error: the model is busy\n").unwrap();
    run.session_gone(1).unwrap();
    assert!(!run.outcome.stopped && run.files.gone.is_none());
    fs::write(
        s.log.join("stderr.log"),
        "No conversation found with session ID: sess-0001\n",
    )
    .unwrap();
    // A run that ended well, or was stopped by someone, did go on.
    run.session_gone(0).unwrap();
    assert!(!run.outcome.stopped);
    run.session_gone(1).unwrap();
    assert!(run.outcome.stopped);
    let why = "Claude Code no longer knows the session sess-0001: the task needs a new start";
    assert_eq!(run.files.gone.as_deref(), Some(why));
    run.actions.stopped = true;
    run.actions.close_with(1).unwrap();
    drop(run);
    let rows = rows(&s.log);
    let stop = rows.iter().find(|r| r["type"] == "stop").unwrap();
    assert_eq!(
        (&stop["requested_by"], &stop["outcome"]),
        (&json!("aeon wake"), &json!("session_gone"))
    );
    assert_eq!(state_of(&s.log).0, "stopped");
}

#[test]
fn what_cannot_go_on_is_not_stopped_and_freeze_is_offered() {
    let state = test_dir("hibernate-refused");
    let req = request_in(&state);
    let logs = state.join("logs");
    let own = std::process::id();
    let m = machine(own, false);
    let start = |argv: &[&str]| {
        let row = json!({"schema": 1, "type": "start", "run_id": "r1", "argv": argv,
            "ts": "2026-01-01T00:00:00.000Z"});
        fs::create_dir_all(&logs).unwrap();
        fs::write(logs.join("actions.jsonl"), format!("{row}\n")).unwrap();
    };
    let offer = "`aeon freeze r1` stops it and keeps its memory; `aeon hibernate r1 --trim` then asks the system to move that memory out of RAM";

    // A tool Aeon has no row for: nothing is asked of its `aeon run`.
    start(&["other-cli", "--x"]);
    let mut hands = Fake::new(vec![m.clone()], vec![living(&logs, &m, own)]);
    let lines = carry_out(&ask("r1", false), &state, &mut hands);
    assert_eq!(
        lines,
        [format!(
            "T7 by Tester: not hibernated, nothing of it was stopped: it runs other-cli, and Aeon knows how to go on with a session only for Mock. {offer}"
        )]
    );
    assert!(!state.join("pause.json").exists());
    assert!(all(&state).unwrap().is_empty());

    // Its `aeon run` knows more than its log, and says why it stays awake.
    start(&["mocktool", "run", "task"]);
    fs::write(logs.join("stdout.log"), "session: sess-0001\n").unwrap();
    let ticket = pause::Ticket::new(&state, &req).unwrap();
    let mut hands = Fake::new(vec![m.clone()], vec![living(&logs, &m, own)]);
    hands.step = Box::new(|| {
        if ticket.asked(false, condition::clock()).unwrap().1.is_some() {
            ticket
                .stay_awake("has a secret on its command line, and Aeon keeps none in a file")
                .unwrap();
        }
    });
    let lines = carry_out(&ask("r1", false), &state, &mut hands);
    drop(hands);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[0].starts_with("T7 by Tester: holds 1.2 GB"),
        "{lines:?}"
    );
    assert_eq!(
        lines[1],
        format!(
            "T7 by Tester: not hibernated, nothing of it was stopped: it has a secret on its command line, and Aeon keeps none in a file. {offer}"
        )
    );
    // The request is gone with its answer: it is not carried out later.
    assert_eq!(ticket.asked(false, condition::clock()).unwrap().1, None);

    // `--dry-run` shows the figures and asks nothing.
    let mut hands = Fake::new(vec![m.clone()], vec![living(&logs, &m, own)]);
    let lines = carry_out(&ask("r1 --dry-run", false), &state, &mut hands);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[0].contains("the agent 800 MB, its builds 400 MB"),
        "{lines:?}"
    );
    assert_eq!(lines[1], "T7 by Tester: nothing was stopped (--dry-run)");
    assert_eq!(ticket.asked(false, condition::clock()).unwrap().1, None);

    // A task Aeon did not start has no `aeon run` that could wake it.
    let mut hands = Fake::new(vec![m], vec![]);
    let lines = carry_out(&ask("T9", false), &state, &mut hands);
    assert!(
        lines[0].starts_with("could not: no run or task T9 runs under `aeon run`"),
        "{lines:?}"
    );
}

#[test]
fn a_run_without_a_task_or_a_known_tool_has_no_plan() {
    let state = test_dir("hibernate-plan");
    let mut req = request_in(&state);
    let work = state.join("work");
    let (mut hooks, mut evidence) = ((), |_: &mut Value| {});
    let carried = Carried::default();
    {
        let inbox = Inbox::new();
        let trial = Run::open(&req, &mut hooks, &work, &state, &mut evidence, inbox, None).unwrap();
        assert!(trial.plan().unwrap_err().contains("trial run"));
    }
    req.program = "agent-cli".into();
    let inbox = Inbox::new();
    let run = Run::open(
        &req,
        &mut hooks,
        &work,
        &state,
        &mut evidence,
        inbox,
        Some(&carried),
    )
    .unwrap();
    let why = run.plan().unwrap_err();
    assert!(
        why.contains("runs agent-cli") && why.contains("Claude Code and Codex"),
        "{why}"
    );
    drop(run);

    // The check of a task is kept as it is, so one with a secret is not kept.
    req.accept = Some(format!("check --token {TOKEN}"));
    let inbox = Inbox::new();
    let mut run = Run::open(
        &req,
        &mut hooks,
        &work,
        &state,
        &mut evidence,
        inbox,
        Some(&carried),
    )
    .unwrap();
    let why = run.plan().unwrap_err();
    assert!(why.contains("a secret in the check of its task"), "{why}");
    // A run that was asked to end is not put to sleep instead.
    run.stop_asked = true;
    assert_eq!(run.plan().unwrap_err(), "is being stopped");
}

#[test]
fn trim_moves_the_memory_of_a_stopped_task_and_says_that_it_only_moves_it() {
    let state = test_dir("hibernate-trim");
    let logs = state.join("logs");
    let own = 50;
    // A task that runs would take its memory back at once.
    let runs = machine(own, false);
    let mut hands = Fake::new(vec![runs.clone()], vec![living(&logs, &runs, own)]);
    let lines = carry_out(&ask("r1 --trim", false), &state, &mut hands);
    assert_eq!(
        lines,
        [
            "T7 by Tester: could not trim it: it runs, and would take its memory back at once. Freeze it first (`aeon freeze r1`), or pause it"
        ]
    );
    assert!(hands.trimmed.is_empty());

    let frozen = machine(own, true);
    let mut hands = Fake::new(vec![frozen.clone()], vec![living(&logs, &frozen, own)]);
    let lines = carry_out(&ask("T7 --trim", false), &state, &mut hands);
    assert_eq!(hands.trimmed, [vec![(100, 7), (101, 7), (102, 7)]]);
    assert_eq!(
        lines,
        [
            "T7 by Tester: its memory was asked out of RAM. Its 3 processes held 1.2 GB in RAM before and hold 3.0 MB now. This only moves the memory to disk (the page file or swap): nothing is given back for good, and it comes back into RAM when the task goes on"
        ]
    );
    // Nothing of it was ended, and it does not sleep.
    assert!(all(&state).unwrap().is_empty());
    // A group that is frozen as a whole leaves its processes looking as if
    // they ran: the task is stopped all the same.
    let mut hands = Fake::new(vec![runs.clone()], vec![living(&logs, &runs, own)]);
    hands.frozen = vec![100, 101, 102];
    let lines = carry_out(&ask("r1 --trim", false), &state, &mut hands);
    assert_eq!(hands.trimmed, [vec![(100, 7), (101, 7), (102, 7)]]);
    assert!(
        lines[0].contains("This only moves the memory to disk"),
        "{lines:?}"
    );
    // One of them that runs takes its memory back at once.
    let mut hands = Fake::new(vec![runs.clone()], vec![living(&logs, &runs, own)]);
    hands.frozen = vec![100, 101];
    let lines = carry_out(&ask("r1 --trim", false), &state, &mut hands);
    assert!(hands.trimmed.is_empty(), "{lines:?}");
    let mut nobody = Fake::new(vec![frozen], vec![]);
    let lines = carry_out(&ask("r9 --trim", false), &state, &mut nobody);
    assert_eq!(
        lines,
        ["could not: no run or task r9 runs under `aeon run`"]
    );
}
