// SPDX-License-Identifier: BSD-3-Clause
//! The chats with a made-up starter: no test starts a process, uses the
//! network or looks at a real state dir. The outputs in `samples` are
//! written after the form each tool gives its stream; no tool was started
//! for them.
use super::stream::{Clean, Reader, Said};
use super::*;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::sync::mpsc;

const READY: &str = include_str!("samples/claude-ready.jsonl");
const SIGNED_OUT: &str = include_str!("samples/claude-signed-out.jsonl");
const LIMIT: &str = include_str!("samples/claude-limit.jsonl");
const CODEX_READY: &str = include_str!("samples/codex-ready.jsonl");
const CODEX_LIMIT: &str = include_str!("samples/codex-limit.jsonl");

/// The session of the samples of Claude, and one of a later chat.
const FIRST: &str = "0b6a3c1e-5d2f-4a7b-9c8d-1e2f3a4b5c6d";
const SECOND: &str = "9d8c7b6a-1f2e-4d3c-8b4a-6f5e4d3c2b1a";

/// What a made-up tool prints and how it ends.
#[derive(Default)]
struct Play {
    lines: Vec<String>,
    code: Option<i32>,
    said: String,
    /// It prints so many lines and then goes on until it is stopped.
    hangs_after: Option<usize>,
}

fn play(text: &str) -> Play {
    Play {
        lines: text.lines().map(str::to_owned).collect(),
        code: Some(0),
        ..Play::default()
    }
}

/// Starts nothing: it hands out the plays in their order and notes the calls.
#[derive(Default)]
struct Made {
    /// The programs that are not installed.
    absent: Vec<&'static str>,
    plays: Mutex<VecDeque<Play>>,
    calls: Mutex<Vec<Call>>,
    stops: Arc<Mutex<usize>>,
    /// The first start waits for a word from here, as a tool that is slow
    /// to come up.
    gate: Mutex<Option<mpsc::Receiver<()>>>,
}

impl Made {
    fn with(plays: Vec<Play>) -> Arc<Self> {
        Arc::new(Self {
            plays: Mutex::new(plays.into()),
            ..Self::default()
        })
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    fn stops(&self) -> usize {
        *self.stops.lock().unwrap()
    }
}

impl Starter for Made {
    fn has(&self, program: &str) -> bool {
        !self.absent.contains(&program)
    }

    fn start(&self, call: Call) -> io::Result<Box<dyn Running>> {
        self.calls.lock().unwrap().push(call);
        let gate = self.gate.lock().unwrap().take();
        if let Some(gate) = gate {
            let _ = gate.recv();
        }
        let play = self.plays.lock().unwrap().pop_front();
        let play = play.ok_or(io::ErrorKind::NotFound)?;
        let (stop, stopped) = mpsc::channel();
        Ok(Box::new(Played {
            lines: play.lines.into(),
            ended: Ended {
                code: play.code,
                said: play.said,
            },
            hangs_after: play.hangs_after,
            stop: Mutex::new(stop),
            stopped,
            stops: self.stops.clone(),
        }))
    }
}

struct Played {
    lines: VecDeque<String>,
    ended: Ended,
    hangs_after: Option<usize>,
    stop: Mutex<mpsc::Sender<()>>,
    stopped: mpsc::Receiver<()>,
    stops: Arc<Mutex<usize>>,
}

impl Running for Played {
    fn line(&mut self) -> io::Result<Option<String>> {
        match &mut self.hangs_after {
            Some(0) => {
                // Until it is stopped, as a tool that still works.
                let _ = self.stopped.recv();
                self.ended.code = None;
                Ok(None)
            }
            left => {
                *left = left.map(|n| n - 1);
                Ok(self.lines.pop_front())
            }
        }
    }

    fn stopper(&self) -> Stop {
        let stop = self.stop.lock().unwrap().clone();
        let (stop, stops) = (Mutex::new(stop), self.stops.clone());
        Arc::new(move || {
            *stops.lock().unwrap() += 1;
            let _ = stop.lock().unwrap().send(());
        })
    }

    fn end(self: Box<Self>) -> Ended {
        self.ended
    }
}

/// A state dir and a registry of a test, and the chats in them.
struct Trial {
    dir: crate::scratch::Scratch,
    made: Arc<Made>,
    /// Whoever runs the tests, as root or not: this Aeon has no rights of
    /// the system, unless a test says so.
    _normal: crate::rights::testing::Pretend,
}

impl Trial {
    fn new(tag: &str, plays: Vec<Play>) -> Self {
        Self::of(tag, Made::with(plays))
    }

    fn of(tag: &str, made: Arc<Made>) -> Self {
        let dir = crate::scratch::test_dir(&format!("chat-{tag}"));
        let _normal = crate::rights::testing::pretend(false, false);
        Self { dir, made, _normal }
    }

    fn root(&self) -> PathBuf {
        self.dir.join("state")
    }

    fn home(&self) -> PathBuf {
        self.dir.join("home")
    }

    /// As an Aeon that was started now.
    fn chat(&self) -> Chat {
        Chat::with(&self.root(), &self.home(), self.made.clone())
    }

    /// Enrol models in the registry: `aeon agents set NAME ...`.
    fn agents(&self, words: &[&str]) {
        let mut args: Vec<OsString> = words.iter().map(OsString::from).collect();
        args.extend(["--root".into(), self.home().into_os_string()]);
        crate::agents::registry::execute(args).unwrap();
    }

    fn say(&self, text: &str) -> (String, Outcome) {
        self.ask(Provider::Claude, text, &Choice::default(), false)
    }

    /// One turn to its end: the answer and how it ended.
    fn ask(&self, provider: Provider, text: &str, asked: &Choice, new: bool) -> (String, Outcome) {
        whole(&self.chat().say(provider, text, asked, new).unwrap())
    }

    /// Wait until so many tools were started.
    fn started(&self, count: usize) {
        for _ in 0..3000 {
            if self.made.calls().len() >= count {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no tool was started");
    }

    /// The records of the kind `chat` in the ledger.
    fn records(&self) -> Vec<Value> {
        let file = crate::store::records_file(self.root());
        let text = fs::read_to_string(file).unwrap_or_default();
        let rows = text
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap());
        rows.filter(|row| row["event"] == EVENT).collect()
    }

    /// Every file below the test's folder with its text.
    fn files(&self) -> Vec<(PathBuf, String)> {
        fn walk(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, out);
                } else {
                    let text = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
                    out.push((path, text));
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.dir, &mut out);
        out
    }
}

/// All pieces of a turn, waiting for its end.
fn whole(turn: &Turn) -> (String, Outcome) {
    let mut answer = String::new();
    loop {
        match turn.wait(Duration::from_secs(30)) {
            Some(Piece::Text(piece)) => answer += &piece,
            Some(Piece::Done(outcome)) => return (answer, outcome),
            None => panic!("the turn did not end"),
        }
    }
}

fn choice(model: &str, effort: &str) -> Choice {
    let some = |word: &str| Some(word.to_owned()).filter(|w| !w.is_empty());
    Choice {
        model: some(model),
        effort: some(effort),
    }
}

fn words(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

/// What keeps Claude's tool to talking, as its row says it.
const TALKS: [&str; 8] = [
    "--tools",
    "",
    "--strict-mcp-config",
    "--safe-mode",
    "--disable-slash-commands",
    "--no-chrome",
    "--permission-prompts",
    "none",
];
const STREAM: [&str; 5] = [
    "--print",
    "--output-format",
    "stream-json",
    "--verbose",
    "--include-partial-messages",
];

#[test]
fn a_turn_is_one_start_of_the_tool_without_tools_and_with_the_text_on_standard_input() {
    let t = Trial::new("turn", vec![play(READY), play(READY)]);
    let (answer, outcome) = t.say("Reply with the word ready");
    assert_eq!((answer.as_str(), outcome), ("ready", Outcome::Answered));
    let label = label(&t.root()).unwrap();
    let calls = t.made.calls();
    let first = &calls[0];
    assert_eq!(first.program, "claude");
    let expected = [&STREAM[..], &["--name", &label], &TALKS[..]].concat();
    assert_eq!(words(&first.args), expected);
    // The text is on standard input, whole and alone, and in no argument.
    assert_eq!(first.input, "Reply with the word ready");
    assert!(first.args.iter().all(|arg| !arg.contains("ready")));
    // In a folder of its own in the state dir, which Aeon leaves empty.
    assert_eq!(first.folder, t.root().join("chat").join("claude"));
    assert_eq!(fs::read_dir(&first.folder).unwrap().count(), 0);

    // The next turn goes on in the session the tool named, by its ID.
    assert_eq!(t.say("And again").1, Outcome::Answered);
    let second = &t.made.calls()[1];
    let expected = [&STREAM[..], &["--resume", FIRST], &TALKS[..]].concat();
    assert_eq!(words(&second.args), expected);
    assert_eq!(second.input, "And again");
    assert_eq!(second.folder, first.folder);
    assert_eq!(fs::read_dir(&first.folder).unwrap().count(), 0);
}

#[test]
fn a_chat_goes_on_after_a_new_start_of_aeon_until_a_new_one_is_asked_for() {
    let again = READY.replace(FIRST, SECOND);
    let t = Trial::new(
        "lasting",
        vec![play(READY), play(READY), play(&again), play(&again)],
    );
    t.say("one");
    // Another Aeon, later: it finds the session.
    t.say("two");
    assert_eq!(t.records().len(), 1, "one chat, one record of its start");
    let fresh = t.ask(Provider::Claude, "three", &Choice::default(), true);
    assert_eq!(fresh.1, Outcome::Answered);
    t.say("four");
    let calls = t.made.calls();
    let resumed = |call: &Call| {
        let at = call.args.iter().position(|a| a == "--resume");
        at.map(|at| call.args[at + 1].clone())
    };
    let sessions: Vec<_> = calls.iter().map(resumed).collect();
    assert_eq!(
        sessions,
        [None, Some(FIRST.to_owned()), None, Some(SECOND.to_owned())]
    );
    // Only a session that begins is given the name.
    let named: Vec<_> = calls
        .iter()
        .map(|c| c.args.contains(&"--name".to_owned()))
        .collect();
    assert_eq!(named, [true, false, true, false]);
    let records = t.records();
    let ids: Vec<_> = records
        .iter()
        .map(|r| r["session"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [FIRST, SECOND]);
    assert_eq!(t.chat().list()[0].kept.session.as_deref(), Some(SECOND));

    // Asked to forget it without a message, the next turn begins anew too.
    t.chat().forget(Provider::Claude).unwrap();
    let kept = &t.chat().list()[0].kept;
    assert_eq!(
        (&kept.session, &kept.label, &kept.started),
        (&None, &None, &None)
    );
}

#[test]
fn the_session_is_called_aeon_at_the_first_eight_characters_of_the_ledgers_id() {
    let t = Trial::new("label", vec![play(READY)]);
    t.say("one");
    // The ledger's ID is the one its chain began with.
    let id = crate::chain::status(&t.root()).id.unwrap();
    assert!(id.len() > 8, "{id}");
    let label = format!("Aeon @ {}", &id[..8]);
    let call = &t.made.calls()[0];
    let at = call.args.iter().position(|a| a == "--name").unwrap();
    assert_eq!(call.args[at + 1], label);
    assert!(is_label(&label));
    let others = [
        "Aeon @ ",
        "Aeon @ 1a2b3c4",
        "Aeon @ 1a2b3c4d5",
        "Aeon @ 1a2b 3c4",
        "aeon @ 1a2b3c4d",
        "1a2b3c4d",
    ];
    for other in others {
        assert!(!is_label(other), "{other}");
    }
    // The start of the chat is one record, found from either side.
    let records = t.records();
    let record = records[0].as_object().unwrap();
    let said = |key: &str| record.get(key).and_then(Value::as_str);
    assert_eq!(said("what"), Some("start"));
    assert_eq!(said("provider"), Some("Claude"));
    assert_eq!(said("session"), Some(FIRST));
    assert_eq!(said("label"), Some(label.as_str()));
    let kept = &t.chat().list()[0].kept;
    assert_eq!(kept.label.as_deref(), Some(label.as_str()));
    assert_eq!(kept.started.as_deref(), said("ts"));
    assert!(kept.last.is_some());

    // A tool without a name for its sessions gets it as the first line of
    // the first message, and only of that.
    let codex = Provider::Codex.tool();
    assert_eq!(codex.label, Label::FirstLine);
    assert_eq!(
        codex.input("hello", Some(&label)),
        format!("{label}\n\nhello")
    );
    assert_eq!(codex.input("hello", None), "hello");
    assert!(!codex.args(None, None, None, Some(&label)).contains(&label));
    let claude = Provider::Claude.tool();
    assert_eq!(claude.input("hello", Some(&label)), "hello");
}

#[test]
fn aeon_keeps_the_session_the_choice_and_the_times_and_no_text() {
    let t = Trial::new("no-text", vec![play(READY), play(SIGNED_OUT)]);
    t.agents(&[
        "set",
        "Claude",
        "--pair",
        "model-a=low,high",
        "--default",
        "model-a",
    ]);
    let asked = choice("model-a", "high");
    t.ask(
        Provider::Claude,
        "A question nobody else reads",
        &asked,
        false,
    );
    t.say("A second question");
    for (path, text) in t.files() {
        for word in ["question", "ready", "Invalid API key"] {
            assert!(!text.contains(word), "{}: {word}", path.display());
        }
    }
    let kept = fs::read_to_string(t.root().join("chat").join("chats.json")).unwrap();
    let kept: Value = serde_json::from_str(&kept).unwrap();
    let claude = kept["chats"]["Claude"].as_object().unwrap();
    let mut keys: Vec<_> = claude.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        ["effort", "label", "last", "model", "session", "started"]
    );
    let record = &t.records()[0];
    let mut keys: Vec<_> = record
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.retain(|key| !key.starts_with("lm") && !key.starts_with("host"));
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "effort", "event", "label", "model", "provider", "session", "ts", "what"
        ]
    );
    assert_eq!(record["model"], "model-a");
    assert_eq!(record["effort"], "high");
}

#[test]
fn models_and_efforts_are_those_of_the_registry_and_a_change_holds_from_the_next_turn() {
    let again = READY.replace(FIRST, SECOND);
    let plays = vec![play(READY), play(READY), play(READY), play(&again)];
    let t = Trial::new("choice", plays);
    t.agents(&[
        "set",
        "Claude",
        "--pair",
        "model-a=low,high",
        "--pair",
        "model-b=medium",
    ]);
    t.agents(&[
        "set",
        "Claude",
        "--model",
        "model-c",
        "--default",
        "model-a",
        "--effort",
        "high",
    ]);
    // What could not stand on a command line is no model of the chat.
    t.agents(&["set", "Claude", "--model", "not a word"]);
    let listed = t.chat().list().remove(0);
    let efforts = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    assert_eq!(
        listed.models.models,
        [
            ("model-a".to_owned(), efforts(&["low", "high"])),
            ("model-b".to_owned(), efforts(&["medium"])),
            ("model-c".to_owned(), efforts(&[])),
        ]
    );
    assert_eq!(listed.next, choice("model-a", "high"));
    let chosen = |call: &Call| {
        let after = |flag: &str| {
            let at = call.args.iter().position(|a| a == flag);
            at.map(|at| call.args[at + 1].clone()).unwrap_or_default()
        };
        choice(&after("--model"), &after("--effort"))
    };
    // Nothing asked: the defaults.
    t.say("one");
    assert_eq!(chosen(&t.made.calls()[0]), choice("model-a", "high"));
    // A default is no choice: it is not remembered in the place of one, and
    // another default of the registry holds from the next turn on.
    let kept = t.chat().list().remove(0).kept;
    assert_eq!((kept.model, kept.effort), (None, None));
    // A change holds from this turn on, in the same session.
    t.ask(Provider::Claude, "two", &choice("model-b", "medium"), false);
    let second = &t.made.calls()[1];
    assert_eq!(chosen(second), choice("model-b", "medium"));
    assert!(second.args.contains(&FIRST.to_owned()));
    // And is remembered, also by a new chat. An effort of another model is not.
    t.say("three");
    assert_eq!(chosen(&t.made.calls()[2]), choice("model-b", "medium"));
    t.ask(Provider::Claude, "four", &choice("model-c", ""), true);
    assert_eq!(chosen(&t.made.calls()[3]), choice("model-c", ""));
    assert_eq!(t.chat().list()[0].next, choice("model-c", ""));

    // What the registry does not have is refused in one line, and nothing starts.
    for (asked, why) in [
        (
            choice("model-z", ""),
            "Claude has no model model-z in Aeon's registry, which has model-a, model-b, model-c",
        ),
        (
            choice("model-a", "max"),
            "model-a has no effort max in Aeon's registry, which has low, high",
        ),
        (
            choice("model-c", "low"),
            "Aeon knows no effort of model-c: `aeon agents set Claude --pair model-c=EFFORT` adds them",
        ),
        (
            choice("--tools", ""),
            "Claude has no model --tools in Aeon's registry, which has model-a, model-b, model-c",
        ),
    ] {
        let refused = t.chat().say(Provider::Claude, "five", &asked, false);
        assert_eq!(refused.err().as_deref(), Some(why));
    }
    assert_eq!(t.made.calls().len(), 4);
    assert_eq!(t.chat().list()[0].next, choice("model-c", ""));

    // Nor is a choice taken that the registry does not have.
    let file = t.root().join("chat").join("chats.json");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, text.replace("model-c", "model-gone")).unwrap();
    assert_eq!(t.chat().list()[0].next, choice("model-a", "high"));
}

#[test]
fn without_models_in_the_registry_the_tool_chooses_and_nothing_can_be_asked_for() {
    let t = Trial::new("no-models", vec![play(READY)]);
    assert_eq!(t.chat().list()[0].models, Models::default());
    t.say("one");
    let call = &t.made.calls()[0];
    assert!(!call.args.iter().any(|a| a == "--model" || a == "--effort"));
    let refused = t
        .chat()
        .say(Provider::Claude, "two", &choice("model-a", ""), false);
    assert_eq!(
        refused.err().as_deref(),
        Some("Aeon knows no model of Claude: `aeon agents set Claude --model MODEL` adds one")
    );
    let refused = t
        .chat()
        .say(Provider::Claude, "two", &choice("", "high"), false);
    assert!(
        refused
            .err()
            .unwrap()
            .starts_with("an effort goes with a model")
    );
}

#[test]
fn a_provider_that_cannot_be_kept_to_talking_is_not_available_and_says_why() {
    let t = Trial::new("closed", vec![play(READY)]);
    let listed = t.chat().list();
    let names: Vec<_> = listed.iter().map(|row| row.provider.name()).collect();
    assert_eq!(
        names,
        ["Claude", "Codex", "Gemini-AG", "Grok", "OpenRouter"]
    );
    assert_eq!(listed[0].closed, None);
    for row in &listed[1..] {
        let tool = row.provider.tool();
        let why = row.closed.as_deref().unwrap();
        let start = format!("`{}` cannot be kept to talking: ", tool.program);
        assert!(why.starts_with(&start), "{why}");
        assert_eq!(why.lines().count(), 1);
        assert_eq!(
            tool.only_talks
                .err()
                .map(|reason| format!("{start}{reason}"))
                .as_deref(),
            Some(why)
        );
        let refused = t
            .chat()
            .say(row.provider, "hello", &Choice::default(), false);
        let name = row.provider.name();
        assert_eq!(
            refused.err().unwrap(),
            format!("{name} is not available: {why}")
        );
    }
    assert!(t.made.calls().is_empty(), "nothing was started");

    // A tool that is not installed.
    let made = Made {
        absent: vec!["claude"],
        ..Made::default()
    };
    let t = Trial::of("absent", Arc::new(made));
    assert_eq!(
        t.chat().closed(Provider::Claude).as_deref(),
        Some("`claude` is not installed")
    );
    let refused = t
        .chat()
        .say(Provider::Claude, "hello", &Choice::default(), false);
    assert_eq!(
        refused.err().unwrap(),
        "Claude is not available: `claude` is not installed"
    );
    assert!(t.made.calls().is_empty());
    assert!(!t.root().exists(), "and nothing was written");
}

#[test]
fn with_the_rights_of_the_system_there_is_no_chat() {
    let t = Trial::new("rights", vec![play(READY)]);
    // Also when the command line of another command allowed a start.
    for allowed in [false, true] {
        let _rights = crate::rights::testing::pretend(true, allowed);
        for row in t.chat().list() {
            assert_eq!(row.closed.as_deref(), Some(crate::rights::NOT_STARTED));
        }
        let refused = t
            .chat()
            .say(Provider::Claude, "hello", &Choice::default(), false);
        let why = format!("Claude is not available: {}", crate::rights::NOT_STARTED);
        assert_eq!(refused.err().unwrap(), why);
    }
    assert!(t.made.calls().is_empty());
    let _normal = crate::rights::testing::pretend(false, false);
    assert_eq!(t.chat().closed(Provider::Claude), None);
}

#[test]
fn the_answer_comes_in_pieces_while_the_tool_runs_and_a_stop_ends_that_tool() {
    // The tool prints up to the first piece of its answer and works on.
    let at = READY.lines().position(|l| l.contains("\"rea\"")).unwrap();
    let hangs = Play {
        hangs_after: Some(at + 1),
        ..play(READY)
    };
    let t = Trial::new("stop", vec![hangs, play(READY)]);
    let chat = t.chat();
    let turn = chat
        .say(Provider::Claude, "one", &Choice::default(), false)
        .unwrap();
    // The first piece is there before the tool has ended.
    assert_eq!(
        turn.wait(Duration::from_secs(30)),
        Some(Piece::Text("rea".into()))
    );
    assert_eq!(turn.poll(), None, "and who asks is not held up");
    assert_eq!(t.made.stops(), 0);
    // While it runs, the chat takes no second turn: never two conversations.
    let second = chat.say(Provider::Claude, "two", &Choice::default(), false);
    assert_eq!(
        second.err().unwrap(),
        "a turn of the chat with Claude is still running"
    );
    assert_eq!(
        chat.forget(Provider::Claude).err().unwrap(),
        "a turn of the chat with Claude is still running"
    );
    assert_eq!(t.made.calls().len(), 1);

    turn.stop();
    assert_eq!(
        turn.wait(Duration::from_secs(30)),
        Some(Piece::Done(Outcome::Stopped))
    );
    assert_eq!(t.made.stops(), 1, "that tool was ended, once");
    assert_eq!(turn.poll(), None);
    // A stop after the end ends nothing.
    turn.stop();
    drop(turn);
    assert_eq!(t.made.stops(), 1);
    // The session it had named is kept, and the chat goes on in it.
    assert_eq!(t.say("three"), ("ready".into(), Outcome::Answered));
    assert!(t.made.calls()[1].args.contains(&FIRST.to_owned()));
    assert_eq!(t.made.stops(), 1);
}

#[test]
fn a_turn_that_nobody_waits_for_is_stopped() {
    let hangs = Play {
        hangs_after: Some(1),
        ..play(READY)
    };
    let t = Trial::new("dropped", vec![hangs, play(READY)]);
    let chat = t.chat();
    let turn = chat
        .say(Provider::Claude, "one", &Choice::default(), false)
        .unwrap();
    t.started(1);
    drop(turn);
    // Its end frees the chat for the next turn.
    let free = || chat.say(Provider::Claude, "two", &Choice::default(), false);
    let mut next = free();
    for _ in 0..3000 {
        if next.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        next = free();
    }
    assert_eq!(whole(&next.unwrap()).1, Outcome::Answered);
    assert_eq!(t.made.stops(), 1);
}

#[test]
fn what_goes_wrong_comes_back_as_one_plain_line() {
    let died = Play {
        lines: vec!["not json at all".into()],
        code: Some(3),
        said: "warning: something\n\u{1b}[31mError:\u{1b}[0m the model is\toverloaded\r\n\n".into(),
        hangs_after: None,
    };
    let silent = Play {
        code: Some(1),
        ..Play::default()
    };
    let plays = vec![play(SIGNED_OUT), play(LIMIT), died, silent];
    let t = Trial::new("errors", plays);
    let lines = [
        "Claude is not signed in: sign in with `claude` itself, then ask again (Invalid API key · Please run /login)",
        "Claude has reached its limit (You've hit your limit · resets 3pm)",
        "Claude: its tool ended with code 3 and no answer: Error: the model is overloaded",
        "Claude: its tool ended with code 1 and no answer",
    ];
    for line in lines {
        // What the tool says in the place of an answer is no piece of one.
        assert_eq!(
            t.say("hello"),
            (String::new(), Outcome::Failed(line.into()))
        );
        assert!(!line.contains(char::is_control));
    }
    // No play is left: the tool does not start.
    let (_, outcome) = t.say("hello");
    let Outcome::Failed(why) = outcome else {
        panic!("{outcome:?}")
    };
    assert!(why.starts_with("Claude: `claude` did not start: "), "{why}");
    assert_eq!(why.lines().count(), 1);
    // What a tool said of its failure is in no file either, nor what was asked.
    for (path, text) in t.files() {
        for word in ["overloaded", "Invalid API key", "hit your limit", "hello"] {
            assert!(!text.contains(word), "{}: {word}", path.display());
        }
    }
}

#[test]
fn control_characters_of_a_terminal_are_taken_out_of_an_answer() {
    let mut clean = Clean::default();
    // A sequence that two pieces share goes whole.
    let pieces = [
        "plain \u{1b}[1;31",
        "mred\u{1b}[0m and \u{1b}]0;a title\u{7}on\r\n",
        "\ttab\u{8}\u{0} \u{1b}]8;;http://x\u{1b}",
        "\\link\u{1b}]8;;\u{1b}\\ \u{9b}2Jend\u{7f}\u{85}\u{1b}",
        "c é ✓",
    ];
    let text: String = pieces.iter().map(|piece| clean.text(piece)).collect();
    assert_eq!(text, "plain red and on\n\ttab link end é ✓");

    // Through a turn: the pieces of the tool, cut in the middle of one.
    let stream = READY
        .replace("\"text\":\"rea\"", r#""text":"\u001b[3""#)
        .replace("\"text\":\"dy\"", r#""text":"2mre\u0007ady\u001b[0m""#);
    let t = Trial::new("clean", vec![play(&stream)]);
    assert_eq!(t.say("one"), ("ready".into(), Outcome::Answered));

    // A string that never ends takes its line with it, and no more.
    let mut clean = Clean::default();
    assert_eq!(
        clean.text("a\u{1b}]0;no end\nnext\u{9d}gone\u{1b}"),
        "a\nnext"
    );
    assert_eq!(clean.text("\nlast"), "\nlast");
}

#[test]
fn a_stop_that_comes_before_the_tool_runs_ends_it_as_soon_as_it_does() {
    let hangs = Play {
        hangs_after: Some(0),
        ..play(READY)
    };
    let (open, gate) = mpsc::channel();
    let made = Made {
        plays: Mutex::new(vec![hangs].into()),
        gate: Mutex::new(Some(gate)),
        ..Made::default()
    };
    let t = Trial::of("early-stop", Arc::new(made));
    let chat = t.chat();
    let turn = chat
        .say(Provider::Claude, "one", &Choice::default(), false)
        .unwrap();
    // The tool is asked for and not there yet.
    t.started(1);
    turn.stop();
    assert_eq!(t.made.stops(), 0);
    open.send(()).unwrap();
    assert_eq!(whole(&turn), (String::new(), Outcome::Stopped));
    assert_eq!(t.made.stops(), 1);
}

#[test]
fn a_session_that_its_tool_goes_on_with_under_another_id_is_followed() {
    let moved = READY.replace(FIRST, SECOND);
    let plays = vec![play(READY), play(&moved), play(&moved)];
    let t = Trial::new("moved", plays);
    t.say("one");
    let began = t.chat().list().remove(0).kept;
    t.say("two");
    let kept = t.chat().list().remove(0).kept;
    assert_eq!(kept.session.as_deref(), Some(SECOND));
    assert!(began.label.is_some() && began.started.is_some());
    assert_eq!((&kept.label, &kept.started), (&began.label, &began.started));
    // The ledger says where it went, once.
    let records = t.records();
    assert_eq!(records.len(), 2);
    let said = |key: &str| records[1][key].as_str();
    assert_eq!(said("what"), Some("moved"));
    assert_eq!((said("from"), said("session")), (Some(FIRST), Some(SECOND)));
    assert_eq!(said("label"), began.label.as_deref());
    t.say("three");
    let third = &t.made.calls()[2];
    assert!(third.args.windows(2).any(|two| two == ["--resume", SECOND]));
    assert_eq!(t.records().len(), 2);
}

#[test]
fn a_damaged_file_of_the_chats_begins_them_anew_and_is_written_whole_again() {
    let t = Trial::new("damaged", vec![play(READY), play(READY)]);
    t.say("one");
    let file = t.root().join("chat").join("chats.json");
    fs::write(&file, "{\"chats\": {\"Claude\": {\"session\": ").unwrap();
    assert_eq!(t.chat().list()[0].kept, Kept::default());
    assert_eq!(t.say("two").1, Outcome::Answered);
    assert!(t.made.calls()[1].args.contains(&"--name".to_owned()));
    let whole = fs::read_to_string(&file).unwrap();
    let whole: Value = serde_json::from_str(&whole).unwrap();
    assert_eq!(whole["chats"]["Claude"]["session"], FIRST);
}

#[test]
fn what_a_hand_wrote_into_the_file_reaches_no_tool_no_terminal_and_no_ledger() {
    let moved = READY.replace(FIRST, SECOND);
    let t = Trial::new("by-hand", vec![play(READY), play(&moved)]);
    t.agents(&["set", "Claude", "--pair", "model-a=low"]);
    t.ask(Provider::Claude, "one", &choice("model-a", "low"), false);
    let file = t.root().join("chat").join("chats.json");
    let text = fs::read_to_string(&file).unwrap();
    let mut kept: Value = serde_json::from_str(&text).unwrap();
    let claude = &mut kept["chats"]["Claude"];
    assert!(claude["label"].is_string() && claude["started"].is_string());
    claude["label"] = "Aeon @ \u{1b}[31mred".into();
    claude["started"] = "\u{1b}]0;a title\u{7}".into();
    claude["last"] = "a b".into();
    claude["model"] = "--tools".into();
    claude["effort"] = "lo w".into();
    fs::write(&file, kept.to_string()).unwrap();
    let listed = t.chat().list().remove(0);
    assert_eq!(listed.kept.session.as_deref(), Some(FIRST));
    let rest = Kept {
        session: None,
        ..listed.kept
    };
    assert_eq!(rest, Kept::default());
    let (done, _) = command(&t, &["--list"], "");
    assert!(!done.unwrap().0.contains('\u{1b}'));
    // The session goes on, and what the ledger hears of it is Aeon's own.
    t.say("two");
    let call = &t.made.calls()[1];
    assert!(call.args.windows(2).any(|two| two == ["--resume", FIRST]));
    let chosen = |arg: &String| arg == "--model" || arg == "--effort";
    assert!(!call.args.iter().any(chosen), "{call:?}");
    let records = t.records();
    assert_eq!(records[1]["what"], "moved");
    assert_eq!(records[1].get("label"), None);
}

#[test]
fn claudes_stream_gives_the_session_the_pieces_and_the_end() {
    let read = |text: &str| {
        let mut reader = Reader::new(Prints::Claude);
        text.lines()
            .flat_map(|l| reader.line(l))
            .collect::<Vec<_>>()
    };
    let text = |piece: &str| Said::Text(piece.into());
    let session = || Said::Session(FIRST.into());
    // Pieces as they come; the whole message that follows is not said again,
    // nor is what it thought.
    assert_eq!(
        read(READY),
        [session(), text("rea"), text("dy"), session(), Said::Done]
    );
    // Without pieces the whole message is the answer.
    let whole: String = READY
        .lines()
        .filter(|l| !l.contains("stream_event"))
        .map(|l| format!("{l}\n"))
        .collect();
    assert_eq!(
        read(&whole),
        [session(), text("ready"), session(), Said::Done]
    );
    // And without that, the result.
    let result: String = whole
        .lines()
        .filter(|l| !l.contains("\"assistant\""))
        .map(|l| format!("{l}\n"))
        .collect();
    assert_eq!(
        read(&result),
        [session(), session(), text("ready"), Said::Done]
    );
    let failed = read(LIMIT);
    assert_eq!(
        failed.last(),
        Some(&Said::Failed("You've hit your limit · resets 3pm".into()))
    );
    assert!(
        !failed
            .iter()
            .any(|said| matches!(said, Said::Text(_) | Said::Done))
    );
    assert_eq!(read("\n{}\n[1]\n{\"type\":\"result\"\n"), []);
}

#[test]
fn codex_is_asked_and_read_as_its_row_says() {
    let codex = Provider::Codex.tool();
    assert_eq!(codex.program, "codex");
    let start = codex.args(None, Some("model-x"), Some("high"), Some("Aeon @ 1a2b3c4d"));
    assert_eq!(
        words(&start),
        [
            "exec",
            "--json",
            "--skip-git-repo-check",
            "-m",
            "model-x",
            "-c",
            "model_reasoning_effort=high",
            "-"
        ]
    );
    let thread = "019b2f4e-6a1c-7d30-9b8e-2c4d6e8f0a1b";
    let resume = codex.args(Some(thread), None, None, None);
    assert_eq!(
        words(&resume),
        [
            "exec",
            "resume",
            "--json",
            "--skip-git-repo-check",
            thread,
            "-"
        ]
    );

    let read = |text: &str| {
        let mut reader = Reader::new(Prints::Codex);
        text.lines()
            .flat_map(|l| reader.line(l))
            .collect::<Vec<_>>()
    };
    let session = Said::Session(thread.into());
    assert_eq!(
        read(CODEX_READY),
        [session, Said::Text("ready".into()), Said::Done]
    );
    let two = CODEX_READY.replace(
        "{\"type\":\"turn.completed\"",
        "{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"more\"}}\n{\"type\":\"turn.completed\"",
    );
    assert_eq!(
        read(&two)[1..3],
        [Said::Text("ready".into()), Said::Text("\n\nmore".into())]
    );
    let why = "You've hit your usage limit. Try again at 3:00 PM.";
    assert_eq!(
        read(CODEX_LIMIT)[1..],
        [Said::Trouble(why.into()), Said::Failed(why.into())]
    );
    assert_eq!(
        stream::failure(Provider::Codex, why),
        format!("Codex has reached its limit ({why})")
    );
}

#[test]
fn every_tool_has_one_row_and_no_row_takes_the_text_as_an_argument() {
    assert_eq!(TOOLS.map(|tool| tool.provider), Provider::ALL);
    assert_eq!(
        TOOLS.map(|tool| tool.program),
        ["claude", "codex", "agy", "grok", "aider"]
    );
    for tool in &TOOLS {
        for form in [tool.start, tool.resume] {
            assert_eq!(
                form.iter().filter(|w| **w == "{options}").count(),
                1,
                "{}",
                tool.program
            );
        }
        assert!(tool.resume.contains(&"{id}") || tool.program == "aider");
        let args = tool.args(
            Some("an-id"),
            Some("a-model"),
            Some("an-effort"),
            Some("Aeon @ 1"),
        );
        assert!(args.iter().all(|arg| !arg.contains('{')), "{args:?}");
        // A session that goes on is not named again.
        assert!(!args.iter().any(|arg| arg == "Aeon @ 1"), "{args:?}");
        for flag in [
            "--message",
            "--message-file",
            "--prompt-file",
            "--prompt-json",
        ] {
            assert!(!args.iter().any(|arg| arg == flag), "{}", tool.program);
        }
        assert_eq!(
            Provider::named(&tool.provider.name().to_uppercase()),
            Some(tool.provider)
        );
    }
    assert_eq!(Provider::named("claude code"), None);
    // An ID that could be taken for an option is none.
    for bad in ["", "-x", "--resume", "a b", "a/b", "a\nb", &"a".repeat(129)] {
        assert!(!stream::id(bad), "{bad}");
    }
    assert!(stream::id(FIRST) && stream::id("019b2f4e_a.b"));
}

#[test]
fn a_session_with_an_id_that_cannot_be_handed_back_is_not_kept() {
    let bad = READY.replace(FIRST, "--dangerously-skip-permissions");
    let t = Trial::new("bad-id", vec![play(&bad), play(READY), play(READY)]);
    let (answer, outcome) = t.say("one");
    assert_eq!(answer, "ready");
    let Outcome::Failed(why) = outcome else {
        panic!("{outcome:?}")
    };
    assert!(why.contains("cannot hand back"), "{why}");
    assert_eq!(t.chat().list()[0].kept.session, None);
    assert!(t.records().is_empty());
    // Nor is one that somebody wrote into the file.
    t.say("two");
    let file = t.root().join("chat").join("chats.json");
    let text = fs::read_to_string(&file).unwrap().replace(FIRST, "--tools");
    fs::write(&file, text).unwrap();
    assert_eq!(t.chat().list()[0].kept.session, None);
    // And the next turn hands it to no tool: it begins anew.
    t.say("three");
    let third = &t.made.calls()[2];
    assert!(!third.args.iter().any(|arg| arg == "--resume"), "{third:?}");
    assert!(third.args.contains(&"--name".to_owned()));
}

fn command(t: &Trial, words: &[&str], input: &str) -> (io::Result<(String, i32)>, String) {
    let args = words.iter().map(OsString::from).collect();
    let mut out = Vec::new();
    let done = cli::run(&t.chat(), args, &mut input.as_bytes(), &mut out, &|| false);
    (done, String::from_utf8(out).unwrap())
}

#[test]
fn the_command_reads_one_message_and_prints_the_answer() {
    let t = Trial::new("command", vec![play(READY), play(SIGNED_OUT)]);
    t.agents(&["set", "Claude", "--pair", "model-a=low,high"]);
    let asked = ["claude", "--model", "model-a", "--effort", "low", "--new"];
    let (done, out) = command(&t, &asked, "Reply with the word ready\n");
    assert_eq!(done.unwrap(), (String::new(), 0));
    assert_eq!(out, "ready\n");
    let call = &t.made.calls()[0];
    assert_eq!(call.input, "Reply with the word ready");
    assert!(
        call.args
            .windows(2)
            .any(|two| two == ["--model", "model-a"])
    );
    assert!(call.args.windows(2).any(|two| two == ["--effort", "low"]));

    let (done, out) = command(&t, &["--list"], "");
    assert_eq!(out, "");
    let (text, code) = done.unwrap();
    assert_eq!(code, 0);
    let label = label(&t.root()).unwrap();
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines[0], "Claude  available");
    assert_eq!(lines[1], "  models  model-a (low, high)");
    assert_eq!(lines[2], "  next    model model-a, effort low");
    let chat = format!("  chat    \"{label}\"  session {FIRST}  since ");
    assert!(lines[3].starts_with(&chat), "{}", lines[3]);
    assert!(lines[4].starts_with("Codex  not available: `codex` cannot be kept to talking: "));
    assert_eq!(lines[5], "  models  none in Aeon's registry");
    assert_eq!(lines[6], "  next    the tool's own model and effort");
    assert_eq!(lines[7], "  chat    none yet");
    assert_eq!(lines.len(), 20);

    // A failure is the error of the command, in the tool's one line.
    let (done, out) = command(&t, &["Claude"], "hello");
    assert_eq!(out, "");
    assert!(
        done.unwrap_err()
            .to_string()
            .starts_with("Claude is not signed in: ")
    );
    // What is no command line of it says so, and nothing is started.
    for wrong in [
        &["Nobody"][..],
        &[],
        &["Claude", "Codex"],
        &["Claude", "--model"],
        &["Claude", "--effort", "--new"],
        &["--list", "Claude"],
        &["--list", "--new"],
        &["Claude", "--bogus"],
    ] {
        let (done, _) = command(&t, wrong, "hello");
        let error = done.unwrap_err();
        let ours = error.get_ref().is_some_and(|e| e.is::<crate::WrongWords>());
        assert!(ours, "{wrong:?}: {error}");
    }
    let (done, _) = command(&t, &["Claude"], " \n");
    assert_eq!(done.unwrap_err().to_string(), "there is no message");
    assert_eq!(t.made.calls().len(), 2);
}

#[test]
fn a_stop_of_the_command_stops_the_turn() {
    let hangs = Play {
        hangs_after: Some(1),
        ..play(READY)
    };
    let t = Trial::new("command-stop", vec![hangs]);
    let args = vec![OsString::from("Claude")];
    let mut out = Vec::new();
    // Asked for while the tool runs.
    let stopped = || t.made.calls().len() == 1;
    let done = cli::run(&t.chat(), args, &mut "hello".as_bytes(), &mut out, &stopped);
    let error = done.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert_eq!(error.to_string(), "the turn with Claude was stopped");
    assert_eq!(t.made.stops(), 1);
}
