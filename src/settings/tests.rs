// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use std::cell::{Cell, RefCell};

thread_local! {
    static MADE_UP: Cell<Option<&'static Settings>> = const { Cell::new(None) };
    static VARIABLES: RefCell<BTreeMap<String, OsString>> = RefCell::default();
}

/// What [`var`] says in the test on this thread, beside its made-up settings.
pub(super) fn variable(name: &str) -> Option<OsString> {
    VARIABLES.with_borrow(|all| all.get(name).cloned())
}

/// A made-up variable, until the made-up settings end. None takes it away.
pub(crate) fn set_variable(name: &str, value: Option<OsString>) {
    VARIABLES.with_borrow_mut(|all| match value {
        Some(value) => all.insert(name.into(), value),
        None => all.remove(name),
    });
}

/// What [`here`] says in the test on this thread.
pub(super) fn made_up() -> Option<&'static Settings> {
    MADE_UP.get()
}

/// The home folder of a unit test: that of its made-up settings, else none.
pub(super) fn home() -> Option<PathBuf> {
    let home = made_up().map(|s| s.home.clone());
    home.filter(|home| !home.as_os_str().is_empty())
}

/// Made-up settings of the test on this thread, until it is dropped.
pub(crate) struct Trial;

impl Drop for Trial {
    fn drop(&mut self) {
        MADE_UP.set(None);
        VARIABLES.with_borrow_mut(BTreeMap::clear);
    }
}

/// From here on this account's home folder is `home`, with this file in it.
pub(crate) fn trial(home: &Path, text: &str) -> Trial {
    std::fs::write(home.join(FILE), text).unwrap();
    MADE_UP.set(Some(Box::leak(Box::new(Settings::of(home)))));
    Trial
}

/// Read the made-up file of this thread again, when it has one.
pub(super) fn renewed() -> bool {
    let home = home();
    if let Some(home) = &home {
        MADE_UP.set(Some(Box::leak(Box::new(Settings::of(home)))));
    }
    home.is_some()
}

fn read(home: &Path, text: &str) -> Settings {
    std::fs::write(home.join(FILE), text).unwrap();
    Settings::of(home)
}

fn none(_: &str) -> Option<OsString> {
    None
}

/// What is wrong in this file: the lines, and why.
fn wrong(home: &Path, text: &str) -> Vec<(usize, String)> {
    let wrong = read(home, text).wrong;
    let line = |w: Wrong| (w.line.unwrap(), w.why);
    wrong.into_iter().map(line).collect()
}

fn held(settings: &Settings, name: &str) -> (String, Source) {
    settings.holds(Setting::named(name).unwrap(), &none, &BTreeMap::new())
}

/// An account whose home folder is `dir`, as `aeon config` meets it.
struct Account {
    dir: crate::scratch::Scratch,
    _trial: Trial,
}

impl Account {
    fn new(name: &str) -> Self {
        let dir = crate::scratch::test_dir(name);
        let trial = trial(&dir, "");
        std::fs::remove_file(dir.join(FILE)).unwrap();
        for name in ["HOME", "LOCALAPPDATA"] {
            set_variable(name, Some(dir.as_os_str().to_owned()));
        }
        Self { dir, _trial: trial }
    }

    /// `aeon config WORDS`: what it prints and nothing beside it, or the error.
    fn config(&self, words: &[&str]) -> Result<String, io::Error> {
        let (said, beside, code) = cli::execute(words.iter().map(Into::into).collect())?;
        assert_eq!((beside, code), (None, 0), "{words:?}: {said}");
        Ok(said)
    }

    fn file(&self) -> String {
        std::fs::read_to_string(self.dir.join(FILE)).unwrap()
    }

    fn names(&self) -> Vec<OsString> {
        let all = std::fs::read_dir(&*self.dir).unwrap();
        let mut all: Vec<_> = all.map(|entry| entry.unwrap().file_name()).collect();
        all.sort();
        all
    }
}

#[test]
fn config_changes_one_setting_at_a_time() {
    let home = Account::new("settings-config");
    let config = |words: &str| home.config(&words.split(' ').collect::<Vec<_>>()).unwrap();
    let said = config("set screen.look panels");
    assert!(
        said.starts_with("screen.look = panels  (") && said.contains(".aeonrc, line "),
        "{said}"
    );
    assert_eq!(config("get screen.look"), "panels\n");
    let text = home.file();
    assert!(
        text.contains("\nlook = panels\n") && text.contains("\n#theme = btop\n"),
        "{text}"
    );

    // A folder is made, and the ledger is there from then on.
    let new = home.dir.join("new");
    let folder = new.to_str().unwrap();
    home.config(&["set", "ledger.folder", folder]).unwrap();
    assert!(new.is_dir());
    assert_eq!(config("get ledger.folder").trim(), folder);
    let state = crate::history::storage::state_of(&Settings::now(), var);
    assert_eq!(state.unwrap(), new);

    // Quotes as they stand in the file.
    config("set identity.name \"Ana\"");
    assert_eq!(config("get identity.name"), "Ana\n");
    config("unset identity.name");
    assert_eq!(config("get identity.name"), "\n");

    // A path is taken from the current folder.
    config("set ledger.notes src");
    let src = std::env::current_dir().unwrap().join("src");
    assert_eq!(config("get ledger.notes").trim(), src.to_str().unwrap());

    // A list may be empty.
    config("set ledger.notes none");
    assert!(home.file().contains("\nnotes = none\n"));
    assert_eq!(config("get ledger.notes"), "none\n");

    assert_eq!(
        config("unset screen.look"),
        "screen.look = classic  (default)\n"
    );
    assert!(home.file().contains("\n#look = panels\n"));

    let before = home.file();
    for (value, says) in [
        ("~/none", "there is no such folder"),
        ("~/new", "lies in the folder of the ledger"),
    ] {
        let e = home.config(&["set", "ledger.notes", value]).unwrap_err();
        assert!(e.to_string().contains(says), "{value}: {e}");
        assert_ne!(e.kind(), io::ErrorKind::InvalidInput, "{value}");
    }
    assert_eq!(home.file(), before);
}

/// A worker could send all that is recorded to another folder.
#[test]
fn inside_a_run_config_changes_nothing() {
    use crate::run::control::testing::{Sign, pretend};
    let home = Account::new("settings-inside");
    let config = |words: &str| home.config(&words.split(' ').collect::<Vec<_>>());
    config("set screen.look panels").unwrap();
    let before = (home.file(), home.names());
    for sign in [
        Sign::Processes,
        Sign::Variable("AEON_FEEDBACK_AGENT", "AgentA"),
    ] {
        let _inside = pretend(sign);
        for words in ["set ledger.folder ~/other", "unset screen.look"] {
            let e = config(words).unwrap_err().to_string();
            assert!(e.contains("only the owner"), "{words}: {e}");
        }
        assert_eq!(config("get screen.look").unwrap(), "panels\n");
        assert_eq!((home.file(), home.names()), before);
    }
}

/// A name in the ledger can't be taken back.
#[test]
fn a_name_for_this_computer_is_checked_before_the_ledger_has_it() {
    let home = Account::new("settings-host");
    let twice = "[ledger]\nhost = one\nhost = two\n";
    std::fs::write(home.dir.join(FILE), twice).unwrap();
    let before = home.names();
    let e = home.config(&["set", "ledger.host", "desk"]).unwrap_err();
    assert!(e.to_string().contains("the lines 2 and 3"), "{e}");
    assert_eq!((home.names(), &*home.file()), (before, twice));
}

/// The file that Aeon makes says of every setting what it does and what it
/// can be, and changes nothing.
#[test]
fn the_new_file_names_every_setting_and_sets_none() {
    let dir = crate::scratch::test_dir("settings-new");
    let text = new_file();
    let new = read(&dir, &text);
    assert!(
        new.set.is_empty() && new.wrong.is_empty(),
        "{:?}",
        new.wrong
    );
    let odd: Vec<_> = text
        .lines()
        .filter(|l| l.len() > 80 || !l.is_ascii())
        .collect();
    assert!(odd.is_empty(), "{odd:?}");
    let off = file::lines(&text).into_iter().filter_map(|l| match l.says {
        Says::Off(name) => Some(format!("{}.{name}", l.section)),
        _ => None,
    });
    let names: Vec<_> = SETTINGS.iter().map(|s| s.name.to_owned()).collect();
    assert_eq!(off.collect::<Vec<_>>(), names);
    let manual = include_str!("../../docs/manual/settings.md");
    for setting in SETTINGS {
        assert!(!setting.about.is_empty(), "{}", setting.name);
        let usual = setting.usual;
        if !usual.is_empty() {
            assert!(setting.read(usual, &dir).is_ok(), "{}", setting.name);
        }
        let (section, name) = setting.place();
        assert!(manual.contains(&format!("`{name}`")), "{section}.{name}");
    }
}

#[test]
fn what_is_wrong_is_named_with_its_line_and_the_nearest_name() {
    let dir = crate::scratch::test_dir("settings-wrong");
    for (text, line, why) in [
        (
            "[screen]\ntheem = dark",
            2,
            "there is no \"theem\" in [screen], did you mean theme?",
        ),
        (
            "[scren]\ntheme = dark",
            1,
            "there is no section [scren], did you mean screen?",
        ),
        ("[screen]\nthemes=x", 2, "did you mean theme?"),
        (
            "[log]\ntheme = dark",
            2,
            "there is no \"theme\" in [log]: it stands in [screen]",
        ),
        (
            "theme = dark\n[screen]",
            1,
            "it stands above the first [section]: theme stands in [screen]",
        ),
        (
            "[screen]\n\ntheme = drak",
            3,
            "there is no theme \"drak\", did you mean dark?",
        ),
        (
            "[screen]\nlook = panel",
            2,
            "screen.look can't be \"panel\", did you mean panels? It can be classic, panels",
        ),
        (
            "[screen]\npanels = agents, evnts",
            2,
            "did you mean events?",
        ),
        ("[screen]\ndelay = 11s", 2, "it is a time from 100ms to 10s"),
        (
            "[screen]\nminutes = 91",
            2,
            "a number of minutes from 1 to 90",
        ),
        (
            "[screen]\nminutes = 0",
            2,
            "a number of minutes from 1 to 90",
        ),
        ("[screen]\nminutes =", 2, "screen.minutes has no value"),
        (
            "[screen]\ntheme dark",
            2,
            "it is no [section], no `name = value`",
        ),
        ("[screen\ntheme = dark", 1, "it is no [section]"),
        (
            "[screen]\ntheme = dark\ntheme = light",
            3,
            "screen.theme is set in line 2 already",
        ),
        (
            "[ledger]\nhost = a b",
            2,
            "up to 64 letters, digits and . _ -",
        ),
        (
            "[ledger]\nfolder = records",
            2,
            "it is a whole path of this system",
        ),
        (
            "[ledger]\nfolder = \"half",
            2,
            "a quote sign is missing or too many",
        ),
        ("[ledger]\nencryption = on", 2, "It can be off"),
        (
            "[log]\nlevel = loud",
            2,
            "off, error, warn, info, debug, trace",
        ),
        ("[identity]\nkeep = tpm", 2, "chip, software, own"),
        (
            "[providers]\naccount-codex = me@example.org",
            2,
            "and no address",
        ),
        ("[providers]\nshow = claud", 2, "did you mean claude?"),
    ] {
        let found = wrong(&dir, text);
        let (at, said) = &found[0];
        assert_eq!(*at, line, "{text:?}: {said}");
        assert!(said.contains(why), "{text:?}: {said}");
    }
    let path = if cfg!(windows) {
        "/data/aeon"
    } else {
        r"C:\aeon"
    };
    let other = wrong(&dir, &format!("[ledger]\nfolder = {path}"));
    assert!(
        other[0].1.contains("whole path of this system"),
        "{other:?}"
    );
    // One line that is wrong takes nothing from the others.
    let some = read(
        &dir,
        "[screen]\nthem = x\nlook = panels\n[nonsense]\na = b\n[log]\nlevel = info",
    );
    assert_eq!(
        some.wrong.iter().filter_map(|w| w.line).collect::<Vec<_>>(),
        [2, 4, 5]
    );
    assert_eq!(
        (some.value("screen.look"), some.log_level()),
        (Some("panels"), Some("info"))
    );
    let stops = some.stops().unwrap();
    assert!(
        stops.contains(".aeonrc, line 2: there is no \"them\"") && stops.contains("line 5"),
        "{stops}"
    );
    assert_eq!(read(&dir, "").stops(), None);
}

/// Where the file may say something of the ledger's folder that is not
/// understood, no other folder takes its place.
#[test]
fn a_ledger_that_cannot_be_told_is_none_and_not_the_usual_one() {
    let dir = crate::scratch::test_dir("settings-lost");
    let there = dir.join("there");
    std::fs::create_dir(&there).unwrap();
    let there = there.to_str().unwrap();
    let folder = |text: &str| read(&dir, text).folder(none);
    let named = format!("[ledger]\nfolder = {there}\n");
    assert_eq!(folder("").unwrap(), None);
    assert_eq!(folder(&named).unwrap(), Some(there.into()));
    for text in [
        format!("[ledger]\nfoldr = {there}"),
        format!("[ledgr]\nfolder = {there}"),
        format!("[ledgr]\nfodler = {there}"),
        format!("folder = {there}"),
        format!("[ledger]\nfolder {there}"),
        format!("[ledger]\nfolder = {there}/gone"),
        "[ledger]\nfolder = here".into(),
        format!("{named}folder = {there}"),
        format!("{named}[ledger]\nfolder = {}", dir.display()),
        format!("[providers]\nledger.folder = {there}"),
        format!("[screen]\nfolder = {there}"),
        format!("[screen]\nledger {there}"),
    ] {
        let e = folder(&text).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{text}");
        assert!(e.to_string().contains("line "), "{e}");
        // The variable says it all the same.
        let by_variable = read(&dir, &text).folder(|_| Some("named".into()));
        assert_eq!(by_variable.unwrap(), Some("named".into()));
        let state = crate::history::storage::state_of(&read(&dir, &text), |_| None);
        assert_eq!(state.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
    // What is wrong elsewhere does not touch the ledger, nor does a wrong
    // line beside the one that names it.
    assert_eq!(folder("[screen]\ntheem = dark").unwrap(), None);
    assert_eq!(folder("[log]\nfolder = logs").unwrap(), None);
    let beside = folder(&format!("{named}hots = desk\n")).unwrap();
    assert_eq!(beside, Some(there.into()));
}

#[test]
fn a_file_that_cannot_be_used_is_said_and_not_passed_over() {
    let dir = crate::scratch::test_dir("settings-unread");
    let path = dir.join(FILE);
    assert_eq!(text(&path, |_| Ok(true)), Ok(None));
    std::fs::write(&path, "[screen]\n").unwrap();
    assert!(text(&path, owned).unwrap().is_some());
    let foreign = text(&path, |_| Ok(false)).unwrap_err();
    assert_eq!(foreign, "it belongs to another account");
    let unknown = text(&path, |_| Err(io::Error::other("no"))).unwrap_err();
    assert_eq!(unknown, "nobody can say whose it is (no)");
    let system = if cfg!(windows) { r"C:\Windows" } else { "/etc" };
    // What the system gives an account is as good as its own under Linux.
    assert_eq!(owned(Path::new(system)).unwrap(), cfg!(unix));
    for bytes in [
        &[0xff, 0xfe, b'[', 0][..],
        &vec![b'#'; LARGEST as usize + 1],
    ] {
        std::fs::write(&path, bytes).unwrap();
        let settings = Settings::of(&dir);
        assert!(settings.folder(none).is_err());
        let stops = settings.stops().unwrap();
        assert!(stops.contains(".aeonrc: it can't be read"), "{stops}");
        assert!(change(&dir, &[("screen.look", Some(vec!["panels".into()]))]).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(Settings::of(&dir).folder(none).is_err());
}

#[cfg(unix)]
#[test]
fn a_link_is_followed_and_stays_a_link() {
    let dir = crate::scratch::test_dir("settings-link");
    let (path, real) = (dir.join(FILE), dir.join("dotfiles"));
    std::os::unix::fs::symlink(&real, &path).unwrap();
    // The folder with the files of the account is away.
    let gone = Settings::of(&dir);
    assert!(gone.folder(none).is_err());
    assert!(
        gone.stops()
            .unwrap()
            .contains("a link to a file that is not there")
    );
    std::fs::write(&real, "# mine\n[screen]\nlook = classic\n").unwrap();
    change(&dir, &[("screen.look", Some(vec!["panels".into()]))]).unwrap();
    assert!(path.symlink_metadata().unwrap().is_symlink());
    let text = std::fs::read_to_string(&real).unwrap();
    assert_eq!(text, "# mine\n[screen]\nlook = panels\n");
}

#[test]
fn a_person_may_write_it_in_their_own_way() {
    let dir = crate::scratch::test_dir("settings-form");
    let spaced = dir.join("a, b #1");
    std::fs::create_dir(&spaced).unwrap();
    let spaced = spaced.to_str().unwrap();
    let text = format!(
        "\u{feff}# mine\r\n[ screen ] # the view\r\n  theme=High Contrast   # easy on the eyes\r\n\
         \tpanels = Events,agents ,  events\r\n#delay = 1s\r\n# delay = 2s\r\n[ledger]\r\n\
         folder = \"{spaced}\" # on the big disk\r\nnotes = \"{spaced}\", ~/notes\r\n[screen]\r\n\
         delay = 1.5s"
    );
    let settings = read(&dir, &text);
    assert_eq!(settings.wrong, []);
    assert_eq!(settings.value("screen.theme"), Some("high contrast"));
    assert_eq!(
        settings.values("screen.panels").unwrap(),
        ["events", "agents"]
    );
    assert_eq!(settings.value("screen.delay"), Some("1500ms"));
    assert_eq!(settings.folder(none).unwrap(), Some(spaced.into()));
    assert_eq!(
        settings.paths("ledger.notes"),
        [PathBuf::from(spaced), dir.join("notes")]
    );
    // A sign without a space before it belongs to the value.
    assert_eq!(wrong(&dir, "[ledger]\nhost = a#b")[0].0, 2);
    let without = read(&dir, "[ledger]\nnotes = none");
    assert!(without.has("ledger.notes") && without.paths("ledger.notes").is_empty());
}

/// The line is changed and nothing else, whatever stands around it.
#[test]
fn a_change_keeps_the_comments_the_order_and_the_line_ends() {
    let dir = crate::scratch::test_dir("settings-change");
    let path = dir.join(FILE);
    let to = |old: &str, name: &str, value: Option<&str>| {
        std::fs::write(&path, old).unwrap();
        let value = value.map(|v| vec![v.to_owned()]);
        change(&dir, &[(name, value)]).unwrap();
        std::fs::read_to_string(&path).unwrap()
    };
    let old =
        "# mine\r\n[log]\r\nlevel=info # for now\r\n\r\n# last\r\n[screen]\r\n#theme = btop\r\n";
    assert_eq!(
        to(old, "log.level", Some("debug")),
        old.replace("level=info", "level= debug")
    );
    assert_eq!(
        to(old, "screen.theme", Some("dark")),
        old.replace("#theme = btop", "theme = dark")
    );
    assert_eq!(to(old, "log.level", None), old.replace("level=", "#level="));
    assert_eq!(to(old, "screen.look", None), old);
    // Out of use and in use again: what its owner wrote behind it stays.
    let off = to(old, "log.level", None);
    let again = to(&off, "log.level", Some("warn"));
    assert_eq!(again, old.replace("level=info", "level= warn"));
    let empty = "[screen]\ndelay = # soon\n";
    assert_eq!(
        to(empty, "screen.delay", Some("1s")),
        "[screen]\ndelay = 1000ms # soon\n"
    );
    let about = "# What `aeon` and `aeon top` open with: classic, one list, or panels.\r\n";
    assert_eq!(
        to(old, "screen.look", Some("panels")),
        format!("{old}\r\n{about}look = panels\r\n")
    );
    let in_log = to(old, "log.folder", Some("~/logs"));
    let (before, after) = in_log
        .split_once("\r\n\r\n# The folder with the logs")
        .unwrap();
    assert!(before.ends_with("level=info # for now"), "{in_log}");
    assert!(
        after.contains("folder = ~/logs\r\n\r\n# last\r\n[screen]"),
        "{in_log}"
    );
    let new = to("[screen]\ntheme = dark", "log.level", Some("warn"));
    assert!(
        new.starts_with("[screen]\ntheme = dark\n\n[log]\n# How much"),
        "{new}"
    );
    assert!(new.ends_with("\nlevel = warn\n"), "{new}");
    // A wrong line is mended by its own name, and stays when another is set.
    let bad = "[screen]\ntheme = drak\nlok = x\n";
    assert_eq!(
        to(bad, "screen.theme", Some("dark")),
        bad.replace("drak", "dark")
    );
    let twice = "[screen]\ntheme = dark\ntheme = light\n";
    std::fs::write(&path, twice).unwrap();
    let e = change(&dir, &[("screen.theme", Some(vec!["btop".into()]))]).unwrap_err();
    assert!(e.contains("the lines 2 and 3: take one out"), "{e}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), twice);
}

#[test]
fn a_first_change_makes_the_whole_file_for_the_account_alone() {
    let dir = crate::scratch::test_dir("settings-first");
    let path = dir.join(FILE);
    // Nothing to take out makes no file.
    change(&dir, &[("screen.look", None)]).unwrap();
    assert!(!path.exists());
    let odd = "a, \"b".to_owned();
    assert!(change(&dir, &[("ledger.notes", Some(vec![odd]))]).is_err());
    assert!(!path.exists());
    let two = ["~/one, two".to_owned(), "~/three #4".into()];
    let new: &New = &[
        ("ledger.notes", Some(two.to_vec())),
        ("screen.look", Some(vec!["panels".into()])),
    ];
    change(&dir, new).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let expected = new_file()
        .replace("#notes = none", "notes = \"~/one, two\", \"~/three #4\"")
        .replace("#look = classic", "look = panels");
    assert_eq!(text, expected);
    assert_eq!(Settings::of(&dir).values("ledger.notes").unwrap(), two);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    #[cfg(windows)]
    assert!(!crate::sign::others_may_read(&std::fs::File::open(&path).unwrap()).unwrap());
    // All or none.
    let half: &New = &[
        ("screen.look", Some(vec!["classic".into()])),
        ("screen.theme", Some(vec!["none".into()])),
    ];
    assert!(
        change(&dir, half)
            .unwrap_err()
            .contains("there is no theme")
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
}

/// `none` says that an account has no name, and that nobody has to be asked.
#[test]
fn an_account_has_the_name_that_its_owner_gives_it() {
    let dir = crate::scratch::test_dir("settings-account");
    let settings = read(
        &dir,
        "[providers]\naccount-claude = work\naccount-grok = None",
    );
    assert_eq!(settings.account("claude"), Some("work"));
    assert!(settings.has("providers.account-grok") && settings.account("grok").is_none());
    assert_eq!(
        (settings.account("codex"), settings.account("others")),
        (None, None)
    );
    let wrong = wrong(&dir, "[providers]\naccount-codex = me@example.com");
    assert!(wrong[0].1.contains("no address"), "{wrong:?}");
}

/// Two programs that change it at once: what each says is in it after that.
#[test]
fn two_changes_at_once_both_stay() {
    let dir = crate::scratch::test_dir("settings-both");
    let one = |name: &'static str, values: [&'static str; 2]| {
        let dir = dir.to_path_buf();
        std::thread::spawn(move || {
            for i in 0..20 {
                change(&dir, &[(name, Some(vec![values[i % 2].into()]))]).unwrap();
            }
        })
    };
    let all = [
        one("screen.theme", ["light", "dark"]),
        one("screen.delay", ["1s", "3s"]),
        one("log.level", ["info", "warn"]),
    ];
    for thread in all {
        thread.join().unwrap();
    }
    let after = Settings::of(&dir);
    assert_eq!(after.wrong, []);
    let values = ["screen.theme", "screen.delay", "log.level"].map(|n| after.value(n).unwrap());
    assert_eq!(values, ["dark", "3000ms", "warn"]);
}

#[test]
fn no_key_and_no_password_is_taken_or_shown() {
    let dir = crate::scratch::test_dir("settings-secret");
    // In pieces, so that no scanner takes them for real ones.
    let key = ["sk-ant-", "api03-", &"aB3dE5fG7h".repeat(4)].concat();
    for text in [
        format!("[ledger]\nhost = {key}"),
        format!("[identity]\nname = {key}"),
        format!("[providers]\naccount-codex = {key}"),
        format!("[providers]\napi_key = {key}"),
        format!("[providers]\n{key}"),
        format!("[screen]\ntheme = {key}"),
    ] {
        let found = wrong(&dir, &text);
        assert_eq!(found, [(2, SECRET.to_owned())], "{text}");
        let settings = read(&dir, &text);
        let said = [settings.stops(), settings.warning(none)].map(Option::unwrap);
        assert!(said.iter().all(|s| !s.contains("aB3dE5")), "{said:?}");
    }
    std::fs::remove_file(dir.join(FILE)).unwrap();
    for name in ["identity.name", "providers.account-claude", "ledger.host"] {
        let e = change(&dir, &[(name, Some(vec![key.clone()]))]).unwrap_err();
        assert_eq!(e, SECRET);
    }
    assert!(!dir.join(FILE).exists());
    // Folders with long names are no keys.
    let long = "~/AppData/Local/Temp/a0a76941d2f62950/e6654cc2-0240-402a-8500-d8cce4d28eb9/x";
    let setting = Setting::named("ledger.notes").unwrap();
    assert_eq!(setting.read(long, &dir).unwrap(), [long]);
}

/// A variable goes before the file, the file before what the screen keeps,
/// and that before what is usual.
#[test]
fn every_value_says_where_it_comes_from() {
    let dir = crate::scratch::test_dir("settings-order");
    let there = dir.join("there");
    std::fs::create_dir(&there).unwrap();
    let text = "[ledger]\nfolder = ~/there\n[screen]\nactions = on\ntheme = dark\n[log]\nlevel = info\n\
                [providers]\nregistry = ~/there";
    let settings = read(&dir, text);
    let kept = BTreeMap::from([
        ("screen.theme", "light".into()),
        ("screen.delay", "700ms".into()),
    ]);
    let get = |key: &str| match key {
        LEDGER => Some("by-variable".into()),
        "AEON_HOME" | "AEON_LOG" => Some("".into()),
        "AEON_UNTESTED_ACTIONS" => Some("0".into()),
        "LOCALAPPDATA" | "HOME" => Some("base".into()),
        _ => None,
    };
    let holds = |name: &str| settings.holds(Setting::named(name).unwrap(), &get, &kept);
    let at = |text: &str, from| (text.to_owned(), from);
    assert_eq!(
        holds("ledger.folder"),
        at("by-variable", Source::Variable(LEDGER))
    );
    let actions = Source::Variable("AEON_UNTESTED_ACTIONS");
    assert_eq!(holds("screen.actions"), at("off", actions));
    assert_eq!(holds("log.level"), at("info", Source::File(7)));
    assert_eq!(
        holds("providers.registry"),
        (there.display().to_string(), Source::File(9))
    );
    assert_eq!(holds("screen.theme"), at("dark", Source::File(5)));
    assert_eq!(holds("screen.delay"), at("700ms", Source::Screen));
    assert_eq!(holds("screen.look"), at("classic", Source::Usual));
    assert_eq!(held(&settings, "screen.actions"), at("on", Source::File(4)));
    let base = Path::new("base").join(".aeon").display().to_string();
    let empty = Settings::default();
    let usual = empty.holds(&SETTINGS[0], &|k| get(k).filter(|_| k != LEDGER), &kept);
    assert_eq!(usual, (base, Source::Usual));
}

#[test]
fn a_variable_that_names_another_folder_is_told_in_one_line() {
    let dir = crate::scratch::test_dir("settings-differs");
    for name in ["one", "two"] {
        std::fs::create_dir(dir.join(name)).unwrap();
    }
    let settings = read(&dir, "\n[ledger]\nfolder = ~/one\n");
    let with = |path: &Path| settings.differs(|key| (key == LEDGER).then(|| path.into()));
    assert_eq!(with(&dir.join("one")), None);
    assert_eq!(
        with(&dir.join("two").join("..").join("one")),
        None,
        "the same folder"
    );
    let said = with(&dir.join("two")).unwrap();
    assert!(
        !said.contains('\n') && said.contains("line 3 of "),
        "{said}"
    );
    assert!(said.contains("two for the ledger") && said.contains("one: the variable goes first"));
    assert_eq!(settings.differs(|_| None), None);
    assert_eq!(settings.differs(|_| Some("".into())), None);
    assert_eq!(read(&dir, "").differs(|_| Some("two".into())), None);
    assert!(
        settings
            .warning(|_| Some("two".into()))
            .unwrap()
            .contains("the variable goes first")
    );
}

/// What is started goes on with the ledger of the one that starts it, also
/// where its home folder is another.
#[test]
fn a_program_that_is_started_gets_the_folder_of_the_ledger() {
    let dir = crate::scratch::test_dir("settings-hand");
    let base = |name: &str| {
        let base = ["HOME", "LOCALAPPDATA"].contains(&name);
        base.then(|| dir.as_os_str().to_owned())
    };
    let given = |text: &str| {
        let mut command = std::process::Command::new("none");
        handed(&read(&dir, text), &mut command, base);
        let mut all = command.get_envs();
        all.find(|(k, _)| *k == LEDGER)
            .and_then(|(_, v)| Some(v?.to_owned()))
    };
    assert_eq!(
        given("[ledger]\nfolder = ~"),
        Some(dir.as_os_str().to_owned())
    );
    let usual = dir.join(".aeon").into_os_string();
    assert_eq!(given(""), Some(usual));
    assert_eq!(given("[ledger]\nfolder = ~/gone"), None);
    // A variable that is set is there already.
    let mut command = std::process::Command::new("none");
    let named = read(&dir, "[ledger]\nfolder = ~");
    handed(&named, &mut command, |_| Some("other".into()));
    assert_eq!(command.get_envs().count(), 0);
}
