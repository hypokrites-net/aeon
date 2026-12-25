// SPDX-License-Identifier: BSD-3-Clause
//! The steps with a made-up terminal, home folder, path and keys.
use super::ask::{SET, Talk, run};
use super::look::{Look, State, Ways, World, look};
use super::steps::Step;
use crate::identity::{Book, Kind, mine};
use crate::settings::{self, LEDGER, tests::Trial};
use crate::sign::fake::Fake;
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

pub(super) fn set(name: &str, value: impl Into<OsString>) {
    settings::tests::set_variable(name, Some(value.into()));
}

pub(super) struct Stage {
    pub world: World,
    pub home: crate::scratch::Scratch,
    _trial: Trial,
}

fn program(file: &Path, text: &str) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

const USUAL: &str = if cfg!(windows) {
    "AppData/Local/.aeon"
} else {
    ".aeon"
};

impl Stage {
    /// A home with this settings file, or none.
    pub(super) fn new(name: &str, text: Option<&str>) -> Self {
        let home = crate::scratch::test_dir(name);
        let trial = settings::tests::trial(&home, text.unwrap_or_default());
        if text.is_none() {
            fs::remove_file(home.join(settings::FILE)).unwrap();
        }
        settings::renew();
        let local = home.join("AppData/Local");
        fs::create_dir_all(&local).unwrap();
        set("HOME", &*home);
        set("LOCALAPPDATA", local);
        let mine = home.join("build").join(crate::install::NAME);
        program(&mine, "this Aeon");
        let world = World {
            home: home.to_path_buf(),
            program: mine,
            path: None,
            me: "ana".into(),
            dirs: vec![home.join("tools")],
            worker: false,
            found: OnceCell::new(),
        };
        Self {
            world,
            home,
            _trial: trial,
        }
    }

    /// The program is on the path, and Codex is here.
    pub(super) fn whole(name: &str, text: Option<&str>) -> Self {
        let mut stage = Self::new(name, text);
        stage.world.path = Some(stage.home.join("build").into());
        program(&stage.home.join("tools/codex"), "a tool");
        stage
    }

    pub(super) fn root(&self) -> PathBuf {
        self.world.root().unwrap()
    }

    pub(super) fn file(&self) -> String {
        fs::read_to_string(self.home.join(settings::FILE)).unwrap()
    }

    /// What `text` is the answer to, one after the other; then nobody is there.
    pub(super) fn answer(&self, answers: &[&str]) -> String {
        let mut person = Person::new(answers);
        run(&self.world, &mut person).unwrap();
        assert!(
            person.answers.is_empty(),
            "{:?}: {}",
            person.answers,
            person.heard
        );
        person.heard
    }

    /// The name of the person who decides in this folder.
    pub(super) fn person(&self, root: &Path) -> Option<String> {
        let book = Book::load(root, false).unwrap();
        let at = mine(&book, &*Fake::of(root), Kind::Person, None)?;
        Some(book.all[at].name.clone())
    }

    pub(super) fn all(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                match path.is_dir() {
                    true => {
                        out.insert(path.clone(), Vec::new());
                        walk(&path, out);
                    }
                    false => {
                        out.insert(path.clone(), fs::read(&path).unwrap());
                    }
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&self.home, &mut out);
        out
    }
}

/// Whoever sits at the terminal.
struct Person {
    answers: VecDeque<String>,
    heard: String,
    /// Looked at before each answer.
    before: Box<dyn FnMut(&str)>,
}

impl Person {
    fn new(answers: &[&str]) -> Self {
        Self {
            answers: answers.iter().map(|a| (*a).to_owned()).collect(),
            heard: String::new(),
            before: Box::new(|_| {}),
        }
    }
}

impl Talk for Person {
    fn say(&mut self, text: &str) -> io::Result<()> {
        self.heard += text;
        Ok(())
    }

    fn hear(&mut self) -> io::Result<Option<String>> {
        (self.before)(&self.heard);
        let answer = self.answers.pop_front();
        self.heard += &answer.clone().map(|a| a + "\n").unwrap_or_default();
        Ok(answer.map(|a| a + "\n"))
    }

    fn width(&self) -> usize {
        80
    }
}

pub(super) fn state(look: &Look, name: &str) -> Option<State> {
    look.items.iter().find(|i| i.name == name).map(|i| i.state)
}

pub(super) fn said(look: &Look, name: &str) -> String {
    let item = look.items.iter().find(|i| i.name == name);
    item.map(|i| i.said.clone()).unwrap_or_default()
}

/// The same without what the width of the terminal makes of it.
pub(super) fn flat(heard: &str) -> String {
    heard.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The steps that were asked, by their titles.
fn steps(heard: &str) -> Vec<&str> {
    let heads = heard.lines().filter(|l| l.starts_with("Step "));
    heads.map(|l| l.split_once(": ").unwrap().1).collect()
}

/// Enter to every question: a new account has all that is recommended.
#[test]
fn enter_alone_sets_everything_up_and_a_second_run_asks_nothing() {
    let stage = Stage::whole("setup-enter", None);
    let before = stage.all();
    let first = look(&stage.world);
    assert_eq!(stage.all(), before, "a look changes nothing");
    for (name, is) in [
        ("program", State::Good),
        ("settings", State::Missing),
        ("ledger", State::Missing),
        ("identity", State::Missing),
        ("notes", State::Missing),
        ("screen", State::Missing),
        ("providers", State::Good),
        ("accounts", State::Missing),
    ] {
        assert_eq!(
            state(&first, name),
            Some(is),
            "{name}: {}",
            said(&first, name)
        );
    }
    assert!(!first.whole());

    let heard = stage.answer(&[""; 9]);
    assert_eq!(
        steps(&heard),
        [
            "where Aeon records",
            "your key",
            "when your key is lost",
            "the screen",
            "a note outside",
            "names for your accounts"
        ],
        "{heard}"
    );
    assert!(
        heard.contains("Step 1 of 6") && heard.contains("Step 6 of 6"),
        "{heard}"
    );
    assert!(heard.contains(SET), "{heard}");
    let root = stage.root();
    assert_eq!(root, stage.home.join(USUAL));
    assert_eq!(stage.person(&root).as_deref(), Some("ana"));
    let recovery = stage.home.join("aeon-recovery.key");
    assert!(
        Fake::of(&root)
            .files
            .lock()
            .unwrap()
            .contains_key(&recovery)
    );
    let settings = settings::here();
    let of = |name| settings.values(name).unwrap().join(", ");
    assert_eq!(
        (of("screen.look"), of("screen.delay")),
        ("classic".into(), "2000ms".into())
    );
    assert_eq!(
        (of("screen.minutes"), of("ledger.notes")),
        ("30".into(), String::new())
    );
    assert_eq!(settings.account("codex"), None);
    assert!(
        stage.file().contains("\naccount-codex = none\n"),
        "{}",
        stage.file()
    );

    let after = look(&stage.world);
    assert!(after.whole(), "{}", after.text(80));
    let before = stage.all();
    let again = stage.answer(&[]);
    assert!(again.contains(SET) && steps(&again).is_empty(), "{again}");
    assert_eq!(stage.all(), before);
}

/// Whoever stops at any question keeps what was done before it, and nothing
/// of the step that was asked for.
#[test]
fn a_stop_at_any_question_leaves_whole_steps() {
    for (n, end) in (0..9).flat_map(|n| [(n, Some("q")), (n, None)]) {
        let stage = Stage::whole(&format!("setup-stop-{n}-{}", end.is_some()), None);
        let answers: Vec<_> = std::iter::repeat_n("", n).chain(end).collect();
        let heard = stage.answer(&answers);
        let asked = steps(&heard).len();
        assert!(
            heard.contains("Skipped, with the command for later:"),
            "{n}: {heard}"
        );
        let settings = settings::here();
        assert_eq!(settings.stops(), None);
        // The step that is asked now has done nothing yet.
        let done = [
            settings.has("ledger.folder"),
            stage.person(&stage.root()).is_some(),
            !Fake::of(&stage.root()).files.lock().unwrap().is_empty(),
            settings.has("screen.look"),
            settings.has("ledger.notes"),
            settings.has("providers.account-codex"),
        ];
        let expected: Vec<_> = (0..6).map(|i| i + 1 < asked).collect();
        assert_eq!(done[..], expected[..], "{n}: {heard}");
        assert_eq!(settings.has("screen.look"), settings.has("screen.minutes"));
        // The next run begins there.
        let next = stage.answer(&["q"]);
        assert_eq!(steps(&next)[0], steps(&heard)[asked - 1], "{n}: {next}");
    }
}

/// Before the first answer of each step nothing is written for it.
#[test]
fn nothing_is_written_before_an_answer() {
    let stage = Stage::whole("setup-before", None);
    let home = stage.home.to_path_buf();
    let seen = std::rc::Rc::new(RefCell::new(Vec::new()));
    let mut person = Person::new(&["s", "s", "s", "s", "s"]);
    let notes = seen.clone();
    person.before = Box::new(move |_| {
        notes
            .borrow_mut()
            .push(home.join(settings::FILE).exists() || home.join(USUAL).exists());
    });
    run(&stage.world, &mut person).unwrap();
    assert_eq!(*seen.borrow(), [false; 5], "{}", person.heard);
    assert!(person.answers.is_empty());
    let heard = person.heard;
    for step in [
        Step::Ledger,
        Step::Identity,
        Step::Screen,
        Step::Notes,
        Step::Accounts,
    ] {
        assert!(
            heard.contains(step.command().split(' ').nth(1).unwrap()),
            "{heard}"
        );
    }
    assert!(!heard.contains(SET), "{heard}");
    // What was skipped is told once.
    assert!(!heard.contains("Left to you:"), "{heard}");
}

/// What is typed is checked at once, and asked again with the reason.
#[test]
fn a_wrong_answer_is_told_and_asked_again() {
    let stage = Stage::whole("setup-wrong", None);
    let secret = ["sk-ant-", "api03-", &"aB3dE5fG7h".repeat(4)].concat();
    let heard = stage.answer(&[
        "yes",
        "data",
        "~/data", // the folder
        "a/b",
        "Ana",
        "3",
        "own",
        "none.pub",
        "~/none.pub",
        "s", // own key, and then not
        "9",
        "Panels",
        "1h",
        "500ms",
        "0",
        "5", // the screen
        "~/none",
        "~/data",
        "~/data/x",
        "none", // notes
        &secret,
        "work", // the account
                // What failed is asked for by the next run.
    ]);
    for part in [
        "ledger.folder can't be \"yes\"",
        "ledger.folder can't be \"data\"",
        "none.pub: type the whole path",
        "a name has up to 64 letters",
        "none.pub",
        "choose a number from 1 to 2",
        "screen.delay can't be \"1h\"",
        "screen.minutes can't be \"0\"",
        "none: there is no such folder",
        "lies in the folder of the ledger",
        "looks like a key or a password, and this file holds none",
    ] {
        assert!(heard.contains(part), "{part}: {heard}");
    }
    // Once as it was typed, and once as the file that is not there.
    assert_eq!(heard.matches("none.pub: ").count(), 2, "{heard}");
    assert!(!heard.contains("That did not work"), "{heard}");
    assert_eq!(stage.root(), stage.home.join("data"));
    assert!(!stage.home.join(USUAL).exists());
    let settings = settings::here();
    assert_eq!(settings.value("screen.look"), Some("panels"));
    assert_eq!(settings.value("screen.delay"), Some("500ms"));
    assert_eq!(settings.value("screen.minutes"), Some("5"));
    assert_eq!(settings.account("codex"), Some("work"));
    assert!(!stage.file().contains(&secret));
    assert_eq!(stage.person(&stage.root()), None);
    // The folder of the ledger that was made is this account's alone.
    let rights = crate::sign::others_may_write(&stage.root()).unwrap();
    assert_ne!(rights, Some(true));
}

/// The key of a person goes into the ledger that was named a step before.
#[test]
fn another_folder_holds_for_the_steps_after_it() {
    let stage = Stage::whole("setup-folder", None);
    let old = stage.home.join(USUAL);
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("events.jsonl"), "").unwrap();
    let heard = stage.answer(&["~/new", "Ben", "", "", "q"]);
    let new = stage.home.join("new");
    assert_eq!(stage.root(), new);
    assert_eq!(stage.person(&new).as_deref(), Some("Ben"));
    assert_eq!(
        fs::read_dir(&old).unwrap().count(),
        1,
        "the old one stays as it is"
    );
    assert!(
        flat(&heard).contains("stays as it is: nothing is moved"),
        "{heard}"
    );
    let after = look(&stage.world);
    assert_eq!(state(&after, "older ledger"), Some(State::Note));
    assert_eq!(
        state(&after, "records"),
        Some(State::Good),
        "{}",
        said(&after, "records")
    );
    assert_eq!(state(&after, "recovery"), Some(State::Good));
}

/// A variable that says something else is told, and its folder is the usual
/// answer, so that both agree.
#[test]
fn a_variable_is_told_and_is_what_enter_takes() {
    let text = "[ledger]\nfolder = ~/file\n";
    let stage = Stage::whole("setup-variable", None);
    for dir in ["file", "variable"] {
        crate::sign::own_folder(&stage.home.join(dir)).unwrap();
    }
    fs::write(stage.home.join(settings::FILE), text).unwrap();
    settings::renew();
    set(LEDGER, stage.home.join("variable"));
    let first = look(&stage.world);
    assert_eq!(state(&first, "ledger"), Some(State::Wrong));
    assert!(said(&first, "ledger").contains("the variable goes first"));
    let heard = stage.answer(&["", "q"]);
    assert!(
        flat(&heard).contains("The variable AEON_HISTORY_DIR names"),
        "{heard}"
    );
    let named = settings::here().path("ledger.folder");
    assert_eq!(named, Some(stage.home.join("variable")));
    assert_eq!(state(&look(&stage.world), "ledger"), Some(State::Good));
}

/// Which ledger a step would write to may hang on the line that is wrong.
#[test]
fn a_broken_file_is_mended_before_anything_is_asked() {
    for text in ["[ledger]\nfoldr = ~/a\n", "[ledger]\nfolder = ~/away\n"] {
        let stage = Stage::whole("setup-broken", Some(text));
        let before = stage.all();
        let heard = stage.answer(&[]);
        let words = flat(&heard);
        assert!(
            words.contains("line 2: ") && words.contains("The settings come first"),
            "{heard}"
        );
        assert!(steps(&heard).is_empty(), "{heard}");
        assert_eq!(stage.all(), before);
        assert!(words.contains("or put a # before that line"), "{heard}");
        let look = look(&stage.world);
        assert_eq!(state(&look, "settings"), Some(State::Wrong));
        assert!(look.text(80).contains("The settings come first"));
    }
}

const REST: &str = "[ledger]\nfolder = ~/own\nnotes = none\n[screen]\nlook = classic\n\
                    delay = 1s\nminutes = 9\n[providers]\naccount-codex = work\n";

pub(super) fn stage_with_rest(name: &str) -> Stage {
    let stage = Stage::whole(name, None);
    crate::sign::own_folder(&stage.home.join("own")).unwrap();
    fs::write(stage.home.join(settings::FILE), REST).unwrap();
    settings::renew();
    stage
}

/// Only on a yes, and never in the place of another program without one.
#[test]
fn the_program_is_copied_only_on_a_yes() {
    let mut stage = stage_with_rest("setup-program");
    let own = stage.world.programs();
    let copy = own.join(crate::install::NAME);
    fs::create_dir_all(&own).unwrap();
    stage.world.path = Some(own.clone().into());
    let title = "aeon in every terminal";
    for answers in [["", "q"], ["no", "q"], ["1", "q"], ["s", "q"]] {
        let heard = stage.answer(&answers);
        assert_eq!(steps(&heard)[0], title, "{heard}");
        assert!(!copy.exists() && heard.contains("aeon install"), "{heard}");
    }
    stage.answer(&["yes", "q"]);
    assert_eq!(fs::read_to_string(&copy).unwrap(), "this Aeon");
    assert_eq!(state(&look(&stage.world), "program"), Some(State::Good));
    // Another one there is told, and replaced only on a yes.
    fs::write(&copy, "that Aeon").unwrap();
    assert_eq!(state(&look(&stage.world), "program"), Some(State::Wrong));
    let heard = stage.answer(&["", "q"]);
    assert!(heard.contains("would be replaced"), "{heard}");
    assert_eq!(fs::read_to_string(&copy).unwrap(), "that Aeon");
    stage.answer(&["2", "q"]);
    assert_eq!(fs::read_to_string(&copy).unwrap(), "this Aeon");

    // One that comes first on the path can't be helped by a copy.
    let first = stage.home.join("first");
    program(&first.join(crate::install::NAME), "that Aeon");
    stage.world.path = Some(std::env::join_paths([&first, &own]).unwrap());
    let after = look(&stage.world);
    assert_eq!(state(&after, "program"), Some(State::Wrong));
    assert!(!Step::Program.wanted(&stage.world));
    stage.world.path = Some(std::env::join_paths([&own, &first]).unwrap());
    let after = look(&stage.world);
    assert_eq!(state(&after, "program"), Some(State::Good));
    assert_eq!(state(&after, "another Aeon"), Some(State::Note));

    // Copied, but the folder is not on the path: the way there is told.
    stage.world.path = None;
    let after = look(&stage.world);
    let item = after.items.iter().find(|i| i.name == "program").unwrap();
    assert!(item.state == State::Missing && item.step.is_none());
    // As one line, or it could not be copied.
    let way = crate::install::way(&own);
    let whole = |text: &str| text.lines().any(|line| line.trim() == way);
    assert!(whole(&after.text(80)), "{}", after.text(80));
    let heard = stage.answer(&["q"]);
    assert!(
        flat(&heard).contains("Left to you: program the copy of it lies in no folder"),
        "{heard}"
    );
    assert!(whole(&heard), "{heard}");
    fs::remove_file(&copy).unwrap();
    let heard = stage.answer(&["yes", "q"]);
    assert_eq!(heard.lines().filter(|line| whole(line)).count(), 2);
}

/// What `aeon setup` asks for, and what it does not.
#[test]
fn the_look_counts_what_is_asked_and_what_is_left() {
    let mut stage = Stage::whole("setup-count", None);
    let next = |stage: &Stage| {
        let text = look(&stage.world).text(80);
        text.lines().last().unwrap().to_owned()
    };
    let n = look(&stage.world).open().count();
    let all = format!("{n} things are missing or wrong: aeon setup asks for ");
    assert_eq!(next(&stage), format!("{all}them."));
    // The copy is there, and its folder is not on the path.
    let own = stage.world.programs();
    program(&own.join(crate::install::NAME), "this Aeon");
    stage.world.path = None;
    let all = all.replace(&n.to_string(), &(n + 1).to_string());
    assert_eq!(next(&stage), format!("{all}{n}, and one is left to you."));
    stage.answer(&[""; 9]);
    let one = "One thing is missing or wrong, and left to you: see above.";
    assert_eq!(next(&stage), one);
    let heard = stage.answer(&[]);
    assert!(heard.contains("There is nothing to ask for"), "{heard}");
    let way = crate::install::way(&own);
    assert!(heard.lines().any(|line| line.trim() == way), "{heard}");
    settings::set(&[("screen.look", None)]).unwrap();
    settings::renew();
    let two = "2 things are missing or wrong: aeon setup asks for 1, and one is left to you.";
    assert_eq!(next(&stage), two);
    stage.world.path = Some(own.into());
    let one = "One thing is missing or wrong: aeon setup asks for it.";
    assert_eq!(next(&stage), one);
    stage.answer(&[""]);
    assert_eq!(next(&stage), SET);
}

/// A program that comes or goes meanwhile takes no answer to another account.
#[test]
fn each_answer_is_for_the_account_that_was_asked_for() {
    let stage = stage_with_rest("setup-accounts");
    let text = stage.file().replace("account-codex = work\n", "");
    fs::write(stage.home.join(settings::FILE), text).unwrap();
    settings::renew();
    program(&stage.home.join("tools/grok"), "a tool");
    let mut person = Person::new(&["s", "one", "two"]);
    let codex = stage.home.join("tools/codex");
    person.before = Box::new(move |heard| {
        if heard.contains("Your name for Codex") && codex.exists() {
            fs::remove_file(&codex).unwrap();
        }
    });
    run(&stage.world, &mut person).unwrap();
    let settings = settings::here();
    let names = ["codex", "grok"].map(|name| settings.account(name));
    assert_eq!(names, [Some("one"), Some("two")], "{}", person.heard);
}

/// The chip is offered only where one works, and the settings may wish for
/// something else.
#[test]
fn a_key_is_made_where_the_person_says() {
    let stage = stage_with_rest("setup-key");
    let root = stage.root();
    let question = |given: &[&str]| {
        let given: Vec<_> = given.iter().map(|g| (*g).to_owned()).collect();
        Step::Identity.next(&stage.world, &given).unwrap()
    };
    let words = |q: super::steps::Question| -> Vec<_> { q.rows.iter().map(|r| r.0).collect() };
    assert_eq!(words(question(&["Ana"])), ["software", "own"]);
    assert_eq!(question(&["Ana"]).usual, "software");
    Fake::of(&root).works.store(true, Ordering::Relaxed);
    assert_eq!(words(question(&["Ana"])), ["chip", "software", "own"]);
    assert_eq!(question(&["Ana"]).usual, "chip");
    settings::keep("identity.keep", "software").unwrap();
    settings::renew();
    assert_eq!(question(&["Ana"]).usual, "software");

    // The public half of the person's own key.
    let ssh = stage.home.join(".ssh");
    fs::create_dir(&ssh).unwrap();
    let secret = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
    let key = secret.verifying_key();
    Fake::of(&root).insert(secret, true);
    let line = crate::sign::Public::Ed25519(key).line();
    fs::write(ssh.join("id_ed25519.pub"), format!("{line} ana\n")).unwrap();
    assert!(question(&["Ana", "own"]).usual.ends_with("id_ed25519.pub"));
    // What is to help when the ledger is lost does not lie in it.
    let heard = stage.answer(&["Ana", "own", "", "~/own/recovery.key", "s"]);
    assert_eq!(stage.person(&root).as_deref(), Some("Ana"), "{heard}");
    assert_eq!(heard.matches("The new file [").count(), 2, "{heard}");
    assert!(!heard.contains("That did not work"), "{heard}");
    assert!(Fake::of(&root).files.lock().unwrap().is_empty());
    let book = Book::load(&root, false).unwrap();
    assert_eq!(book.all[book.admin().unwrap()].held.keeping, "own");
}

/// What fails says why, does nothing, and is asked again.
#[test]
fn a_step_that_fails_is_asked_again() {
    let stage = stage_with_rest("setup-fails");
    let root = stage.root();
    Fake::of(&root).fail(Some("the person said no"));
    let heard = stage.answer(&["Ana", "", "s"]);
    assert!(
        heard.contains("That did not work: the person said no"),
        "{heard}"
    );
    assert_eq!(
        heard.matches("Your name, as the ledger says it").count(),
        2,
        "{heard}"
    );
    Fake::of(&root).fail(None);
    assert_eq!(stage.person(&root), None);
    assert!(!look(&stage.world).whole());
}

/// Another person's ledger: this account can't sign there by itself.
#[test]
fn an_account_without_a_key_is_told_who_can_add_one() {
    let stage = stage_with_rest("setup-other");
    let root = stage.root();
    let words = ["create", "Ana", "--kind", "person"].map(str::to_owned);
    crate::identity::run(&root, &*Fake::of(&root), &words, false).unwrap();
    let book = Book::load(&root, false).unwrap();
    crate::sign::Keys::withdraw(&*Fake::of(&root), &book.all[book.admin().unwrap()].held).unwrap();
    let after = look(&stage.world);
    assert_eq!(state(&after, "identity"), Some(State::Note));
    assert!(said(&after, "identity").contains("Ana can sign here"));
    assert_eq!(state(&after, "recovery"), Some(State::Note));
    assert!(after.whole(), "{}", after.text(80));
}

/// A place that failed, and a folder that is gone, are wrong and not missing.
#[test]
fn notes_go_outside_at_once_and_a_gone_folder_is_told() {
    let stage = stage_with_rest("setup-notes");
    let text = stage.file().replace("notes = none\n", "");
    fs::write(stage.home.join(settings::FILE), text).unwrap();
    settings::renew();
    let usb = stage.home.join("usb");
    fs::create_dir(&usb).unwrap();
    let heard = stage.answer(&["Ana", "", "s", "~/usb"]);
    assert!(heard.contains("notes: number"), "{heard}");
    assert_eq!(fs::read_dir(&usb).unwrap().count(), 1);
    assert_eq!(state(&look(&stage.world), "notes"), Some(State::Good));
    fs::remove_dir_all(&usb).unwrap();
    assert_eq!(state(&look(&stage.world), "notes"), Some(State::Wrong));
}

#[test]
fn a_look_fits_the_terminal_and_a_program_reads_the_same() {
    let stage = Stage::new("setup-text", None);
    let look = look(&stage.world);
    for width in [60, 80, 200] {
        for item in &look.items {
            for ways in [Ways::None, Ways::Cut] {
                let text = item.text(width, ways);
                let long = text.lines().find(|line| line.chars().count() >= width);
                assert_eq!(long, None, "{width}");
            }
            let text = item.text(width, Ways::Whole);
            let whole = |way: &str| text.lines().any(|line| line.ends_with(way));
            assert!(item.state == State::Good || item.way.lines().all(whole));
        }
    }
    let doc = look.json();
    assert_eq!(doc["set"], false);
    let items = doc["items"].as_array().unwrap();
    assert_eq!(items.len(), look.items.len());
    let ledger = items.iter().find(|i| i["name"] == "ledger").unwrap();
    assert_eq!(ledger["state"], "missing");
    assert_eq!(ledger["way"], Step::Ledger.command());
    let settings = doc["settings"].as_array().unwrap();
    assert!(
        settings.iter().all(|s| s["from"] == "default"),
        "{settings:?}"
    );
    assert!(look.text(80).contains("ledger.folder"));
}

/// The rights of the folder: who else can write there.
#[cfg(unix)]
#[test]
fn a_ledger_that_others_can_change_is_wrong() {
    use std::os::unix::fs::PermissionsExt;
    let stage = stage_with_rest("setup-rights");
    let root = stage.root();
    for (mode, is) in [
        (0o700, State::Good),
        (0o755, State::Good),
        (0o775, State::Wrong),
    ] {
        fs::set_permissions(&root, fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(state(&look(&stage.world), "rights"), Some(is), "{mode:o}");
    }
    let file = stage.home.join(settings::FILE);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o666)).unwrap();
    let all = look(&stage.world).items;
    let wrong = all
        .iter()
        .find(|i| i.name == "settings" && i.state == State::Wrong);
    assert!(wrong.unwrap().way.starts_with("chmod 600"));
}

/// The command that is told does what it says, in a folder of this test.
#[cfg(windows)]
#[test]
fn a_ledger_that_others_can_change_is_mended_by_the_line_that_is_told() {
    use std::os::windows::process::CommandExt;
    let mut stage = stage_with_rest("setup-rights");
    let root = stage.root();
    stage.world.me = std::env::var("USERNAME").unwrap();
    let run = |line: &str| {
        let mut cmd = crate::quiet::command("cmd");
        cmd.raw_arg(format!("/c {line}"));
        assert!(cmd.status().unwrap().success(), "{line}");
    };
    let everyone = "*S-1-1-0:(OI)(CI)F";
    run(&format!(
        "icacls \"{}\" /grant \"{everyone}\"",
        root.display()
    ));
    let after = look(&stage.world);
    assert_eq!(state(&after, "rights"), Some(State::Wrong));
    run(&format!(
        "icacls \"{}\" /remove \"*S-1-1-0\"",
        root.display()
    ));
    assert_eq!(state(&look(&stage.world), "rights"), Some(State::Good));
    let item = after.items.iter().find(|i| i.name == "rights").unwrap();
    // For PowerShell as well, which knows no `%NAME%`.
    assert!(!item.way.contains('%'), "{}", item.way);
    run(&item.way);
    assert_eq!(state(&look(&stage.world), "rights"), Some(State::Good));
    fs::write(root.join("mine"), "").unwrap();
}

#[test]
fn providers_are_named_as_far_as_aeon_knows_them() {
    let stage = stage_with_rest("setup-providers");
    let of = || said(&look(&stage.world), "providers");
    assert_eq!(of(), "Codex (no sign-in seen)");
    // Aeon does not know how Claude is signed in, and says nothing of it.
    let claude = stage.home.join("tools/claude");
    program(&claude, "a tool");
    assert_eq!(of(), "Claude, Codex (no sign-in seen)");
    fs::remove_file(claude).unwrap();
    fs::create_dir(stage.home.join(".codex")).unwrap();
    fs::write(stage.home.join(".codex/auth.json"), "{}").unwrap();
    assert_eq!(of(), "Codex (signed in)");
    let at = crate::clock::now() - chrono::Duration::hours(2);
    let line = serde_json::json!({"event": "probe", "agent": "Codex", "window": "weekly",
        "used_pct": 5, "resets_at": "2999-01-07T00:00:00Z", "ts": crate::clock::exact(at)});
    crate::store::record::append(&stage.root(), line.as_object().unwrap().clone()).unwrap();
    assert_eq!(of(), "Codex (signed in, figures from 2h ago)");
    set("OPENROUTER_API_KEY", "x");
    assert!(of().ends_with("OpenRouter (signed in)"), "{}", of());
    fs::remove_file(stage.home.join("tools/codex")).unwrap();
    settings::tests::set_variable("OPENROUTER_API_KEY", None);
    assert_eq!(state(&look(&stage.world), "providers"), Some(State::Note));
}

/// The agent of a run could send all that is recorded elsewhere, or make
/// itself the administrator.
#[test]
fn inside_a_run_nothing_is_asked() {
    let mut stage = Stage::whole("setup-worker", None);
    stage.world.worker = true;
    let before = stage.all();
    let mut person = Person::new(&["", ""]);
    let why = run(&stage.world, &mut person).unwrap_err().to_string();
    assert!(why.contains("only the owner"), "{why}");
    assert_eq!((person.answers.len(), stage.all()), (2, before));
}

/// `s`, `q` and what stands in quotes.
#[test]
fn a_name_that_is_also_a_key_goes_in_quotes() {
    let stage = stage_with_rest("setup-quotes");
    let heard = stage.answer(&["\"q\"", "", "s"]);
    assert_eq!(stage.person(&stage.root()).as_deref(), Some("q"), "{heard}");
}
