// SPDX-License-Identifier: BSD-3-Clause
//! The settings file `.aeonrc` as the built program meets it, in a made-up
//! home folder.
use aeon::scratch::Scratch;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const USUAL: &str = if cfg!(windows) {
    "local/.aeon"
} else {
    ".aeon"
};

struct Home {
    dir: Scratch,
    /// Variables besides those that point here.
    more: Vec<(&'static str, String)>,
}

/// What a command printed, said beside it, and its exit code.
type Said = (String, String, i32);

impl Home {
    fn new(name: &str) -> Self {
        let dir = aeon::scratch::test_dir(name);
        for sub in ["ledger", "local", "roaming"] {
            fs::create_dir(dir.join(sub)).unwrap();
        }
        fs::write(dir.join("projects.txt"), "Website\n").unwrap();
        let more = Vec::new();
        Self { dir, more }
    }

    fn with(name: &str, settings: &str) -> Self {
        let home = Self::new(name);
        home.write(settings);
        home
    }

    fn write(&self, settings: &str) {
        fs::write(self.dir.join(".aeonrc"), settings).unwrap();
    }

    fn file(&self) -> String {
        fs::read_to_string(self.dir.join(".aeonrc")).unwrap()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn aeon(&self, words: &str) -> Said {
        let mut command = Command::new(env!("CARGO_BIN_EXE_aeon"));
        command.args(words.split_whitespace());
        command.env("HOME", &*self.dir);
        command.env("USERPROFILE", &*self.dir);
        command.env("LOCALAPPDATA", self.path("local"));
        command.env("APPDATA", self.path("roaming"));
        for name in [
            "AEON_HISTORY_DIR",
            "AEON_HOME",
            "AEON_LOG",
            "AEON_RUN_ID",
            "AEON_FEEDBACK_AGENT",
            "AEON_UNTESTED_ACTIONS",
            "XDG_CONFIG_HOME",
        ] {
            command.env_remove(name);
        }
        command.envs(self.more.iter().map(|(n, v)| (n, v)));
        command.current_dir(&*self.dir);
        let out = command.output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (
            text(out.stdout),
            text(out.stderr),
            out.status.code().unwrap(),
        )
    }

    /// Record a file, which says where the ledger is.
    fn record(&self) -> Said {
        self.aeon("record file projects projects.txt")
    }

    fn recorded(&self, folder: &str) -> bool {
        self.path(folder).join("config/projects").is_file()
    }

    /// All that is in the home folder but the list of agents, which the screen
    /// makes when there is none.
    fn all(&self) -> Vec<PathBuf> {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.ends_with("roaming") || path.ends_with(".config") {
                    continue;
                }
                if path.is_dir() {
                    walk(&path, out);
                }
                out.push(path);
            }
        }
        let mut out = Vec::new();
        walk(&self.dir, &mut out);
        out.sort();
        out
    }
}

/// The argument, then the variable, then the file, then the usual folder.
#[test]
fn every_command_goes_to_the_ledger_that_the_settings_name() {
    let mut home = Home::new("settings-order");
    let (_, err, code) = home.record();
    assert_eq!((&*err, code), ("", 0));
    assert!(home.recorded(USUAL) && !home.recorded("ledger"));

    home.write("[ledger]\nfolder = ~/ledger\n");
    let (_, err, code) = home.record();
    assert_eq!((&*err, code), ("", 0));
    assert!(home.recorded("ledger"));

    fs::create_dir(home.path("other")).unwrap();
    let other = home.path("other").display().to_string();
    home.more.push(("AEON_HISTORY_DIR", other.clone()));
    let (_, err, code) = home.record();
    assert_eq!(code, 0);
    assert!(home.recorded("other"));
    let told = |err: &str| {
        let line = err.lines().next().unwrap();
        assert!(
            line.contains("AEON_HISTORY_DIR names") && line.contains(&other),
            "{err}"
        );
        assert!(
            line.contains("line 2 of") && line.contains("the variable goes first"),
            "{err}"
        );
        assert_eq!(err.matches("HISTORY_DIR").count(), 1, "{err}");
    };
    told(&err);
    for command in [
        "quota",
        "runs --json",
        "config get ledger.folder",
        "config list",
        "ledger head",
        "top",
    ] {
        told(&home.aeon(command).1);
    }
    // What only prints what the program knows by itself says nothing of it.
    for command in ["--version", "help", "completions zsh", "card"] {
        assert_eq!(home.aeon(command).1, "", "{command}");
    }

    fs::create_dir(home.path("third")).unwrap();
    let third = home.path("third").display().to_string();
    let (_, _, code) = home.aeon(&format!("record file projects projects.txt --root {third}"));
    assert!(code == 0 && home.recorded("third"));

    // Both name one folder: nothing to say.
    home.more = vec![(
        "AEON_HISTORY_DIR",
        home.path("ledger").display().to_string(),
    )];
    assert_eq!(home.record().1, "");
}

/// A file that can't be understood stops what would write, and says where.
#[test]
fn a_broken_file_stops_the_commands_and_not_the_screen() {
    for (name, text, says) in [
        (
            "line",
            "[ledger]\nfoldr = ~/ledger\n",
            "line 2: there is no \"foldr\"",
        ),
        (
            "section",
            "[ledgr]\nfolder = ~/ledger\n",
            "line 1: there is no section [ledgr]",
        ),
        (
            "value",
            "\n[screen]\ndelay = 1h\n",
            "line 3: screen.delay can't be \"1h\"",
        ),
        (
            "gone",
            "[ledger]\nfolder = ~/away\n",
            "is not there. Is its disk away?",
        ),
    ] {
        let home = Home::with(&format!("settings-broken-{name}"), text);
        let before = home.all();
        for command in [
            "record file projects projects.txt",
            "ledger build",
            "quota",
            "run --agent A --task T1::P --run-id r1 --log logs -- none",
            "config get screen.look",
        ] {
            let (out, err, code) = home.aeon(command);
            assert_eq!((&*out, code), ("", 1), "{name} {command}: {err}");
            assert!(
                err.contains(".aeonrc") && err.contains(says),
                "{name} {command}: {err}"
            );
        }
        assert_eq!(home.all(), before, "{name}");
        let (out, _, code) = home.aeon("top");
        assert_eq!(code, 0, "{name}");
        let warning = out.lines().find(|l| l.starts_with("WARNING"));
        assert!(warning.unwrap().contains(".aeonrc"), "{name}: {out}");
        assert!(out.contains(says), "{name}: {out}");
        if name != "value" {
            assert!(out.contains("No ledger is shown"), "{name}: {out}");
            assert_eq!(home.all(), before, "{name}");
        }
        let (out, err, code) = home.aeon("config list");
        assert!(code == 1 && err.contains(says), "{name}: {err}");
        assert!(out.contains("screen.look"), "{out}");
        for command in ["--version", "help", "config path"] {
            assert_eq!(home.aeon(command).2, 0, "{name} {command}");
        }
    }
}

#[test]
fn config_reads_and_changes_one_setting_at_a_time() {
    let home = Home::new("settings-config");
    let file = home.path(".aeonrc");
    assert_eq!(
        home.aeon("config path").0.trim(),
        file.display().to_string()
    );
    assert_eq!(
        home.aeon("config get screen.look"),
        ("classic\n".into(), String::new(), 0)
    );
    assert!(!file.exists());

    let (out, err, code) = home.aeon("config set screen.look panels");
    assert_eq!((&*err, code), ("", 0));
    assert!(
        out.starts_with("screen.look = panels  (") && out.contains(".aeonrc, line "),
        "{out}"
    );
    assert_eq!(home.aeon("config get screen.look").0, "panels\n");
    let text = home.file();
    assert!(
        text.contains("\nlook = panels\n") && text.contains("\n#theme = btop\n"),
        "{text}"
    );

    // A folder is made, and a path is taken from the current folder.
    let (_, _, code) = home.aeon("config set ledger.folder new");
    assert!(code == 0 && home.path("new").is_dir());
    let new = home.aeon("config get ledger.folder").0;
    assert!(
        Path::new(new.trim()).is_absolute() && new.trim().ends_with("new"),
        "{new}"
    );
    home.record();
    assert!(home.recorded("new") && !home.recorded(USUAL));

    // Quotes as they stand in the file.
    assert_eq!(home.aeon("config set identity.name \"Ana\"").2, 0);
    assert_eq!(home.aeon("config get identity.name").0, "Ana\n");
    assert_eq!(home.aeon("config unset identity.name").2, 0);

    // A list may be empty.
    assert_eq!(home.aeon("config set ledger.notes none").2, 0);
    assert!(home.file().contains("\nnotes = none\n"));
    assert_eq!(home.aeon("config get ledger.notes").0, "none\n");

    let (out, _, code) = home.aeon("config unset screen.look");
    assert_eq!((&*out, code), ("screen.look = classic  (default)\n", 0));
    assert!(home.file().contains("\n#look = panels\n"));

    let before = home.file();
    let secret = ["sk-ant-", "api03-", &"aB3dE5fG7h".repeat(4)].concat();
    let secret = format!("config set identity.name {secret}");
    for (command, says, exit) in [
        ("config get look", "did you mean screen.look?", 2),
        (
            "config set screen.lok panels",
            "did you mean screen.look?",
            2,
        ),
        ("config set screen.look panel", "did you mean panels?", 2),
        ("config set screen.minutes 0", "from 1 to 90", 2),
        (&secret, "looks like a key", 2),
        (
            "config set ledger.notes ~/none",
            "there is no such folder",
            1,
        ),
        (
            "config set ledger.notes ~/new",
            "lies in the folder of the ledger",
            1,
        ),
        ("config set screen.look", "", 2),
        ("config", "", 2),
    ] {
        let (out, err, code) = home.aeon(command);
        assert_eq!((&*out, code), ("", exit), "{command}: {err}");
        assert!(err.contains(says), "{command}: {err}");
        assert!(!err.contains("aB3dE5"), "{err}");
    }
    assert_eq!(home.file(), before);

    // A worker could send all that is recorded to another folder.
    let mut inside = home;
    inside.more.push(("AEON_FEEDBACK_AGENT", "A".into()));
    let (_, err, code) = inside.aeon("config set ledger.folder other");
    assert!(code == 1 && err.contains("only the owner"), "{err}");
    assert_eq!(inside.file(), before);
}

/// A name in the ledger can't be taken back.
#[test]
fn a_name_for_this_computer_is_checked_before_the_ledger_has_it() {
    let twice = "[ledger]\nhost = one\nhost = two\n";
    let home = Home::with("settings-host", twice);
    let before = home.all();
    let (_, err, code) = home.aeon("config set ledger.host desk");
    assert!(code == 1 && err.contains("the lines 2 and 3"), "{err}");
    assert_eq!((home.all(), &*home.file()), (before, twice));
}

/// By hand it could go into the ledger, too.
#[test]
fn the_name_of_the_computer_itself_is_refused() {
    let mut home = Home::with("settings-own-name", "[ledger]\nhost = MyBox\n");
    assert_eq!(home.aeon("config get ledger.host").0, "MyBox\n");
    home.more.push(("HOSTNAME", "mybox".into()));
    let (_, err, code) = home.record();
    assert!(
        code == 1 && err.contains("the name of the computer"),
        "{err}"
    );
    assert!(!home.recorded(USUAL));
    let (_, err, code) = home.aeon("config set ledger.host mybox");
    assert!(
        code == 2 && err.contains("the name of the computer"),
        "{err}"
    );
}

#[test]
fn the_list_says_where_each_value_comes_from() {
    let mut home = Home::with(
        "settings-list",
        "[screen]\nlook = panels\n[log]\nlevel = info\n",
    );
    home.more.push(("AEON_LOG", "warn".into()));
    let (out, _, code) = home.aeon("config list");
    assert_eq!(code, 0);
    let row = |name: &str| {
        let line = out.lines().find(|l| l.split(' ').next() == Some(name));
        let words: Vec<_> = line.unwrap().split_whitespace().skip(1).collect();
        words.join(" ")
    };
    assert_eq!(row("screen.look"), "panels (file, line 2)");
    assert_eq!(row("screen.theme"), "btop (default)");
    assert_eq!(row("log.level"), "warn (variable AEON_LOG)");
    let (out, _, _) = home.aeon("config list --json");
    let doc: serde_json::Value = serde_json::from_str(&out).unwrap();
    let all = doc["settings"].as_array().unwrap();
    let level = all.iter().find(|s| s["name"] == "log.level").unwrap();
    assert_eq!(
        (&level["value"], &level["from"]),
        (&"warn".into(), &"variable".into())
    );
    let look = all.iter().find(|s| s["name"] == "screen.look").unwrap();
    assert_eq!((&look["from"], &look["line"]), (&"file".into(), &2.into()));
}

/// The acts, and the folder of the logs that they look in.
#[test]
fn the_acts_are_turned_on_in_the_file_and_the_variable_goes_first() {
    let mut home = Home::with(
        "settings-acts",
        "[screen]\nactions = on\n[log]\nfolder = ~/runs\n",
    );
    fs::create_dir_all(home.path("runs")).unwrap();
    let (_, err, code) = home.aeon("freeze none");
    assert!(
        code == 1 && err.contains("no run or task none is running"),
        "{err}"
    );
    home.more.push(("AEON_UNTESTED_ACTIONS", "0".into()));
    let (_, err, code) = home.aeon("freeze none");
    assert!(code == 2 && err.contains("Actions are off"), "{err}");
}

/// A run without `--log` has its logs in the folder of the settings, and what
/// its command records goes to the same ledger, whatever its home folder is.
#[cfg(unix)]
#[test]
fn a_run_takes_its_folder_and_hands_on_the_ledger() {
    let home = Home::with(
        "settings-run",
        "[ledger]\nfolder = ~/ledger\n[log]\nfolder = ~/runs\n",
    );
    let script = home.path("look");
    fs::write(&script, "printf %s \"$AEON_HISTORY_DIR\" > seen").unwrap();
    let run = "run --agent A --task T1::Website --run-id r1 -- sh look";
    let (_, err, code) = home.aeon(run);
    assert_eq!(code, 0, "{err}");
    assert!(home.path("runs/r1").is_dir());
    let seen = fs::read_to_string(home.path("seen")).unwrap();
    assert_eq!(Path::new(&seen), home.path("ledger"));
    assert!(home.path("ledger/events.jsonl").is_file() && !home.path(USUAL).exists());
    // What the command line names goes first.
    let there = "run --agent A --task T1::Website --run-id r2 --log here -- sh look";
    let (_, err, code) = home.aeon(there);
    assert_eq!(code, 0, "{err}");
    assert!(home.path("here").is_dir() && !home.path("runs/r2").exists());
    let (out, _, _) = home.aeon("runs --json");
    assert!(out.contains("\"r1\""), "{out}");
}

#[test]
fn a_copy_of_the_program_goes_where_it_is_told_to() {
    let mut home = Home::new("settings-install");
    let name = format!("aeon{}", std::env::consts::EXE_SUFFIX);
    let to = home.path("bin").join(&name);
    let (out, err, code) = home.aeon("install --to bin");
    assert_eq!((&*err, code), ("", 0));
    assert!(
        out.contains("is a copy of this program") && out.contains("not on your path"),
        "{out}"
    );
    let same = |a: &Path| fs::read(a).unwrap() == fs::read(env!("CARGO_BIN_EXE_aeon")).unwrap();
    assert!(same(&to));
    fs::write(&to, "another").unwrap();
    let (_, err, code) = home.aeon("install --to bin");
    assert!(code == 1 && err.contains("--replace"), "{err}");
    assert_eq!(fs::read(&to).unwrap(), b"another");
    assert_eq!(home.aeon("install --to bin --replace").2, 0);
    assert!(same(&to));
    for wrong in ["install bin", "install --to", "install --to a --to b"] {
        assert_eq!(home.aeon(wrong).2, 2, "{wrong}");
    }
    home.more.push(("AEON_FEEDBACK_AGENT", "A".into()));
    let (_, err, code) = home.aeon("install --to other");
    assert!(code == 1 && err.contains("only the owner"), "{err}");
    assert!(!home.path("other").exists());
}

/// Without a terminal it looks, says so, and asks nothing. (On Windows this
/// would ask the security chip of whoever runs the test.)
#[cfg(unix)]
#[test]
fn setup_without_a_terminal_only_looks() {
    let home = Home::new("settings-setup");
    let before = home.all();
    let (out, err, code) = home.aeon("setup");
    assert_eq!(code, 4, "{err}");
    assert!(err.contains("the questions need a terminal"), "{err}");
    assert!(
        out.contains("missing  ledger") && out.contains("screen.look"),
        "{out}"
    );
    let (checked, err, code) = home.aeon("--setup --check");
    assert_eq!((&*err, code), ("", 4));
    assert_eq!(checked, out);
    let (out, _, code) = home.aeon("setup --check --json");
    let doc: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert!(code == 4 && doc["set"] == false && doc["items"].as_array().unwrap().len() > 9);
    assert_eq!(home.all(), before);
    for wrong in ["setup --json", "setup now", "setup --check --check"] {
        assert_eq!(home.aeon(wrong).2, 2, "{wrong}");
    }
    // A file that can't be understood is what it is there for.
    home.write("[ledger]\nfoldr = x\n");
    let (out, _, code) = home.aeon("setup --check");
    assert!(code == 4 && out.contains("did you mean folder?"), "{out}");
}
