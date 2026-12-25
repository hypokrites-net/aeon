// SPDX-License-Identifier: BSD-3-Clause
//! Each form of the service against a kept one, and the managers made up: no
//! test asks or changes the services of the computer it runs on.
use super::linux::{Account, Here};
use super::windows::{self, Entries, Found, OWN, PER_USER};
use super::*;
use crate::scratch::test_dir;
use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::rc::Rc;

/// A path with all that a service file could read as something else.
const ODD: &str = "/home/zoë m/100% \"$x\" o'k\\n/café/aeon";

fn words(line: &str) -> Vec<OsString> {
    line.split_whitespace().map(OsString::from).collect()
}

fn asks(line: &str) -> Ask {
    ask(words(line)).unwrap()
}

fn account(name: &str, home: &str) -> Account {
    Account {
        name: name.into(),
        home: home.into(),
        root: false,
    }
}

/// A computer in `disk`, whose managers are the programs in its folder `bin`.
fn here(disk: &Path, me: Account, program: &str) -> Here {
    Here {
        disk: disk.into(),
        config: format!("{}/.config", me.home),
        me,
        runtime: Some("/run/user/1000".into()),
        search: vec![disk.join("bin")],
        program: program.into(),
        elsewhere: false,
        background: false,
        wait: std::time::Duration::ZERO,
    }
}

fn plain_here(disk: &Path) -> Here {
    here(
        disk,
        account("anna", "/home/anna"),
        "/home/anna/.local/bin/aeon",
    )
}

/// The made text is the kept one, whose hash stands there as SEAL.
fn kept(made: &str, kept: &str) {
    let kept = kept.replace("\r\n", "\n");
    let seal = hash(made);
    assert_eq!(made, kept.replace(": SEAL\n", &format!(": {seal}\n")));
}

macro_rules! kept {
    ($made:expr, $name:literal) => {
        kept(
            $made,
            include_str!(concat!("../../tests/fixtures/service/", $name)),
        )
    };
}

#[test]
fn the_words_of_the_command_and_which_go_together() {
    let all = asks("install --system --user anna --dry-run");
    assert_eq!(all.verb, Verb::Install);
    assert_eq!(all.user.as_deref(), Some("anna"));
    assert!(all.system && all.dry_run && !all.sign_in);
    assert!(asks("print --sign-in").sign_in);
    assert_eq!(asks("status --system").verb, Verb::Status);
    for wrong in [
        "",
        "start",
        "print more",
        "install --user anna",
        "install --system --user",
        "install --system --user --dry-run",
        "install --system --sign-in",
        "install --system --system",
        "remove --system --user anna",
        "remove --sign-in",
        "status --dry-run",
        "print --dry-run",
    ] {
        let why = ask(words(wrong)).unwrap_err();
        assert!(why.get_ref().unwrap().is::<crate::WrongWords>(), "{wrong}");
    }
}

#[test]
fn a_unit_of_systemd_is_as_it_was_kept() {
    let dir = test_dir("service-unit");
    let own = plain_here(&dir);
    let plan = systemd::plan(&own, &own.me, false);
    assert!(!plan.root);
    assert_eq!(
        plan.files[0].path,
        "/home/anna/.config/systemd/user/aeon.service"
    );
    kept!(&plan.files[0].text, "systemd-user.service");
    let odd = here(&dir, account("zoë", "/home/zoë m"), ODD);
    let plan = systemd::plan(&odd, &odd.me, true);
    assert!(plan.root);
    assert_eq!(plan.files[0].path, "/etc/systemd/system/aeon.service");
    kept!(&plan.files[0].text, "systemd-system-odd-names.service");
}

#[test]
fn the_files_of_openrc_are_as_they_were_kept() {
    let dir = test_dir("service-rc");
    let odd = here(&dir, account("zoë", "/home/zoë m"), ODD);
    let plan = openrc::plan(&odd, &odd.me, true).unwrap();
    assert!(plan.root);
    let paths: Vec<_> = plan.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["/etc/init.d/aeon", "/etc/conf.d/aeon"]);
    assert!(plan.files[0].program && !plan.files[1].program);
    kept!(&plan.files[0].text, "openrc-init");
    kept!(&plan.files[1].text, "openrc-conf-odd-names");
    // The name is part of a command that a shell of root reads.
    for name in ["a b", "a;b", "$(id)", "a:b", "a'b"] {
        let own = account(name, "/home/a");
        assert!(openrc::plan(&odd, &own, true).is_err(), "{name}");
    }
    // No command here says that it has services of a user.
    assert!(openrc::plan(&odd, &odd.me, false).is_err());
}

/// No line of a file can be added by a name, and no shell of the user is in
/// it.
#[test]
fn a_line_break_in_a_path_is_refused() {
    let dir = test_dir("service-break");
    fs::create_dir_all(dir.join("run/systemd/system")).unwrap();
    let odd = "/home/anna/x\nExecStartPre=/bin/evil/aeon";
    let here = here(&dir, account("anna", "/home/anna"), odd);
    let why = linux::carry_out(&asks("print"), &here).unwrap_err();
    assert!(why.to_string().contains("line break"), "{why}");
}

#[test]
fn a_file_is_known_again_only_as_it_was_made() {
    let text = sealed(&format!("one\n{SEAL}\ntwo\n"));
    assert_eq!(whose(None), Whose::Nobodys);
    assert_eq!(whose(Some(&text)), Whose::Ours);
    for changed in [
        text.replace("two", "three"),
        text.clone() + "more\n",
        text.replace("one\n", ""),
    ] {
        assert_eq!(whose(Some(&changed)), Whose::Changed, "{changed}");
    }
    assert_eq!(whose(Some("one\ntwo\n")), Whose::Others);
}

#[test]
fn only_root_makes_a_service_of_the_computer_and_gets_the_whole_of_it_printed() {
    for (runs, files) in [
        (
            "run/systemd/system",
            &["/etc/systemd/system/aeon.service"][..],
        ),
        ("run/openrc", &["/etc/init.d/aeon", "/etc/conf.d/aeon"]),
    ] {
        let dir = test_dir("service-root");
        fs::create_dir_all(dir.join(runs)).unwrap();
        fs::create_dir_all(dir.join("etc")).unwrap();
        let accounts = "root:x:0:0::/root:/bin/sh\nboss:x:0:0::/b:/bin/sh\nbea:x:1001:1001:Bea:/home/bea:/bin/sh\n";
        fs::write(dir.join("etc/passwd"), accounts).unwrap();
        let mut here = plain_here(&dir);
        let ask = asks("install --system --user bea");
        // It would run what another account can change.
        let why = linux::carry_out(&ask, &here).unwrap_err().to_string();
        assert!(why.contains("a program that anna can change"), "{why}");
        here.program = "/usr/local/bin/aeon".into();
        let (out, beside, code) = linux::carry_out(&ask, &here).unwrap();
        assert_eq!(code, BY_HAND);
        assert!(beside.unwrap().contains("only root"));
        assert!(out.starts_with("# In a shell of root:\n"), "{out}");
        for file in files {
            let begins = format!("cat > {file} <<'AEON-END'\n");
            assert!(out.contains(&begins), "{out}");
            assert!(!here.at(file).exists());
        }
        assert!(out.contains("/home/bea") && !out.contains("/home/anna/bin"));
        // The same is printed, and that is no failure.
        let print = asks("print --system --user bea");
        let (printed, _, code) = linux::carry_out(&print, &here).unwrap();
        assert_eq!((printed, code), (out, 0));
        // Never as root, by whatever name.
        for name in ["root", "boss", "nobody-here"] {
            let ask = asks(&format!("install --system --user {name}"));
            assert!(linux::carry_out(&ask, &here).is_err(), "{name}");
        }
        here.me.root = true;
        for line in ["install", "install --system", "print", "remove"] {
            let why = linux::carry_out(&asks(line), &here).unwrap_err();
            assert!(why.to_string().contains("never runs as root"), "{why}");
        }
        assert!(linux::carry_out(&ask, &here).is_ok());
        // An account that /etc/passwd does not have, and a shell that names it
        // so.
        here.me = account("root", "/home/anna");
        assert!(linux::carry_out(&asks("print"), &here).is_err());
    }
}

/// What is printed would replace a file: that is said before it.
#[test]
fn a_file_that_is_there_already_is_named_before_what_is_printed() {
    let dir = test_dir("service-there");
    let here = plain_here(&dir);
    for folder in ["run/openrc", "etc/conf.d"] {
        fs::create_dir_all(dir.join(folder)).unwrap();
    }
    let print = || linux::carry_out(&asks("print --system"), &here).unwrap().0;
    assert!(!print().contains("is there and not"));
    fs::write(dir.join("etc/conf.d/aeon"), "aeon_path='/mine'\n").unwrap();
    let out = print();
    let (before, _) = out.split_once("cat > ").unwrap();
    assert!(before.contains("# /etc/conf.d/aeon is there"), "{out}");
}

#[test]
fn without_a_manager_that_is_known_nothing_is_guessed() {
    let dir = test_dir("service-none");
    let why = linux::carry_out(&asks("print"), &plain_here(&dir)).unwrap_err();
    assert!(why.to_string().contains("neither systemd nor OpenRC"));
}

#[test]
fn a_word_for_a_shell_stays_one() {
    assert_eq!(linux::quoted("/etc/init.d/aeon"), "/etc/init.d/aeon");
    assert_eq!(linux::quoted("a b"), "'a b'");
    assert_eq!(linux::quoted("o'k $x"), r"'o'\''k $x'");
    assert_eq!(linux::quoted(""), "''");
}

#[test]
fn a_folder_with_a_colon_is_no_part_of_the_path() {
    let path = linux::path("/home/a/x:y/aeon", "/home/a");
    assert!(path.starts_with("/home/a/.local/bin:/home/a/bin:"));
    // Each folder once.
    let path = linux::path("/usr/bin/aeon", "/home/a");
    assert_eq!(path.split(':').filter(|dir| *dir == "/usr/bin").count(), 1);
}

/// The managers as programs that write down how they were called.
#[cfg(unix)]
mod made_up {
    use super::linux::Plan;
    use super::*;
    use crate::scratch::Scratch;
    use std::process::Command;

    /// What `sh` prints for a text; the words are `$1` and so on.
    fn sh(text: &str, words: &[&str]) -> (bool, String) {
        let mut sh = Command::new("/bin/sh");
        let out = sh.args(["-c", text, "sh"]).args(words).output().unwrap();
        let said = String::from_utf8(out.stdout).unwrap();
        (out.status.success(), said)
    }

    struct Computer {
        dir: Scratch,
        here: Here,
    }

    impl Computer {
        /// `runs`: the folder that says which manager runs.
        fn new(runs: &str) -> Self {
            let dir = test_dir("service-made-up");
            for folder in [runs, "bin"] {
                fs::create_dir_all(dir.join(folder)).unwrap();
            }
            let here = plain_here(&dir);
            let made = Self { dir, here };
            for name in ["systemctl", "loginctl", "rc-service", "rc-update"] {
                made.program(name);
            }
            made.says("systemctl", RUNS);
            made
        }

        /// It is written by another process: one of ours that writes it could
        /// keep it from being started.
        fn program(&self, name: &str) {
            let text = "#!/bin/sh\nd='DIR'\necho \"NAME $*\" >> \"$d/calls\"\n[ ! -e \"$d/says-NAME\" ] || cat \"$d/says-NAME\"\n[ ! -e \"$d/fails-NAME\" ] || { echo \"no bus\" >&2; exit 1; }\n";
            let text = text.replace("DIR", self.dir.to_str().unwrap());
            let text = text.replace("NAME", name);
            let file = self.dir.join("bin").join(name);
            let make = "printf %s \"$1\" > \"$2\" && chmod 755 \"$2\"";
            assert!(sh(make, &[&text, file.to_str().unwrap()]).0);
        }

        fn says(&self, name: &str, text: &str) {
            fs::write(self.dir.join(format!("says-{name}")), text).unwrap();
        }

        fn fails(&self, name: &str) {
            fs::write(self.dir.join(format!("fails-{name}")), "").unwrap();
        }

        /// How the managers were called since the last time.
        fn calls(&self) -> Vec<String> {
            let file = self.dir.join("calls");
            let calls = fs::read_to_string(&file).unwrap_or_default();
            let _ = fs::remove_file(&file);
            calls.lines().map(str::to_owned).collect()
        }

        fn does(&self, line: &str) -> io::Result<Told> {
            linux::carry_out(&asks(line), &self.here)
        }
    }

    const UNIT: &str = "/home/anna/.config/systemd/user/aeon.service";
    const RUNS: &str =
        "LoadState=loaded\nActiveState=active\nActiveEnterTimestamp=\nUnitFileState=enabled\n";

    #[test]
    fn a_unit_of_the_user_is_made_started_and_taken_away() {
        let made = Computer::new("run/systemd/system");
        let unit = made.here.at(UNIT);
        made.says("loginctl", "Linger=no\n");
        // First only told.
        let (out, beside, code) = made.does("install --dry-run").unwrap();
        assert!(out.contains("systemctl --user enable --now aeon.service"));
        assert!(beside.unwrap().contains("nothing is done"));
        assert_eq!(code, 0);
        assert!(!unit.exists());
        assert!(made.calls().iter().all(|call| call.starts_with("loginctl")));

        let (out, _, code) = made.does("install").unwrap();
        assert_eq!(code, 0);
        assert!(out.contains("installed and running"), "{out}");
        assert!(out.contains("loginctl enable-linger"), "{out}");
        kept!(&fs::read_to_string(&unit).unwrap(), "systemd-user.service");
        let calls = made.calls();
        assert_eq!(
            calls[..3],
            [
                "loginctl show-user anna --property=Linger",
                "systemctl --user daemon-reload",
                "systemctl --user enable --now aeon.service"
            ]
        );
        // Then whether it stays, and nothing else.
        assert!(calls[3].starts_with("systemctl --user show aeon.service"));
        assert_eq!(calls.len(), 4);
        // It goes on without a sign-in already: no more is said of that.
        made.says("loginctl", "Linger=yes\n");
        let (out, ..) = made.does("install").unwrap();
        assert!(!out.contains("linger"), "{out}");
        made.calls();

        let (_, _, _) = made.does("remove --dry-run").unwrap();
        assert!(unit.exists());
        made.calls();
        let (out, ..) = made.does("remove").unwrap();
        assert!(out.contains("removed"), "{out}");
        assert!(!unit.exists());
        let calls = made.calls();
        assert_eq!(
            calls[1..],
            [
                "systemctl --user disable --now aeon.service",
                "systemctl --user daemon-reload"
            ]
        );
        let (out, ..) = made.does("remove").unwrap();
        assert_eq!(out, "not installed\n");
    }

    #[test]
    fn a_unit_that_somebody_changed_or_made_is_neither_replaced_nor_removed() {
        let made = Computer::new("run/systemd/system");
        let unit = made.here.at(UNIT);
        made.does("install").unwrap();
        let mine = fs::read_to_string(&unit).unwrap();
        made.calls();
        for other in [
            mine.replace("RestartSec=5", "RestartSec=9"),
            "[Service]\n".into(),
        ] {
            fs::write(&unit, &other).unwrap();
            for line in ["install", "remove", "remove --dry-run"] {
                assert!(made.does(line).is_err(), "{line}");
            }
            assert_eq!(fs::read_to_string(&unit).unwrap(), other);
            assert!(!made.calls().iter().any(|call| call.contains("able --now")));
        }
        // One that is as it was made is replaced by that of another Aeon.
        fs::write(&unit, sealed(&format!("old\n{SEAL}\n"))).unwrap();
        let (out, ..) = made.does("install --dry-run").unwrap();
        assert!(out.contains("systemctl --user restart aeon.service\n"));
        made.calls();
        let restarts = |calls: Vec<String>| calls.iter().any(|call| call.contains(" restart "));
        made.does("install").unwrap();
        assert_eq!(fs::read_to_string(&unit).unwrap(), mine);
        // The old one may still run, and then it is not enough to start it.
        assert!(restarts(made.calls()));
        made.does("install").unwrap();
        assert!(!restarts(made.calls()));
    }

    /// A view in the background holds the place that the service needs.
    #[test]
    fn a_service_that_cannot_stay_is_not_said_to_run() {
        let mut made = Computer::new("run/systemd/system");
        made.here.background = true;
        let why = made.does("install").unwrap_err().to_string();
        assert!(why.contains("aeon top --quit"), "{why}");
        assert!(!made.here.at(UNIT).exists());
        assert!(!made.calls().iter().any(|call| call.contains("able --now")));
        let (_, beside, _) = made.does("install --system").unwrap();
        assert!(beside.unwrap().contains("aeon top --quit"));
        // For whatever other reason: the manager began it, and it ended.
        made.here.background = false;
        made.says(
            "systemctl",
            "LoadState=loaded\nActiveState=activating\nUnitFileState=enabled\n",
        );
        let why = made.does("install").unwrap_err().to_string();
        assert!(why.contains("the service does not stay"), "{why}");
        assert!(why.contains("aeon service remove"), "{why}");
    }

    /// This shell may have another folder of settings than the manager.
    #[test]
    fn a_unit_goes_where_the_manager_of_the_user_looks() {
        let mut made = Computer::new("run/systemd/system");
        made.here.config = "/home/anna/dots".into();
        made.does("install").unwrap();
        assert!(made.here.at(UNIT).exists());
        made.does("remove").unwrap();
        let looks = "UnitPath=/etc/systemd/user /home/anna/dots/systemd/user\n";
        made.says("systemctl", &format!("{looks}{RUNS}"));
        made.does("install").unwrap();
        assert!(!made.here.at(UNIT).exists());
        let there = "/home/anna/dots/systemd/user/aeon.service";
        assert!(made.here.at(there).exists());
    }

    /// Somebody took it out of the runlevel by hand: that keeps nothing.
    #[test]
    fn a_service_of_openrc_goes_also_when_it_starts_by_itself_no_more() {
        let made = Computer::new("run/openrc");
        made.does("install").unwrap();
        made.fails("rc-update");
        let (out, ..) = made.does("remove").unwrap();
        assert!(out.contains("rc-update --user del aeon default: no bus"));
        let init = "/home/anna/.config/rc/init.d/aeon";
        assert!(!made.here.at(init).exists(), "{out}");
    }

    #[test]
    fn a_manager_that_refuses_is_heard_and_a_service_that_does_not_stop_stays() {
        let made = Computer::new("run/systemd/system");
        made.says("systemctl", "");
        made.fails("systemctl");
        let why = made.does("install").unwrap_err().to_string();
        assert!(why.contains("systemctl --user daemon-reload: no bus"));
        assert!(why.contains("aeon service remove"), "{why}");
        assert!(made.does("remove").is_err());
        assert!(made.here.at(UNIT).exists());
    }

    #[test]
    fn the_status_is_one_line_with_the_manager_and_the_time() {
        let made = Computer::new("run/systemd/system");
        let status = |text: &str| {
            made.says("systemctl", text);
            made.does("status").unwrap().0
        };
        let since = "ActiveEnterTimestamp=Fri 2026-12-25 10:00:00 CET";
        let runs = status(&format!(
            "LoadState=loaded\nActiveState=active\n{since}\nUnitFileState=enabled\n"
        ));
        assert_eq!(
            runs,
            "installed and running since Fri 2026-12-25 10:00:00 CET, by systemd, as your own service\n"
        );
        let failed = status(
            "LoadState=loaded\nActiveState=failed\nActiveEnterTimestamp=\nUnitFileState=disabled\n",
        );
        assert!(failed.contains("not running: it failed"), "{failed}");
        assert!(failed.contains("does not start by itself"), "{failed}");
        assert_eq!(status("LoadState=not-found\n"), "not installed\n");
        // Both were asked, the user's own first.
        let calls = made.calls();
        assert!(calls[calls.len() - 2].starts_with("systemctl --user show"));
        assert!(calls[calls.len() - 1].starts_with("systemctl show"));
    }

    #[test]
    fn openrc_has_services_of_a_user_where_it_says_so() {
        let made = Computer::new("run/openrc");
        made.does("install").unwrap();
        let rc = made.here.at("/home/anna/.config/rc");
        let init = rc.join("init.d/aeon");
        kept!(&fs::read_to_string(&init).unwrap(), "openrc-init-user");
        assert!(rc.join("runlevels/default").is_dir());
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&init).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        assert_eq!(
            made.calls()[1..],
            [
                "rc-update --user add aeon default",
                "rc-service --user aeon start",
                "rc-service --user aeon status"
            ]
        );
        assert!(made.does("status").unwrap().0.contains("does not say"));
        let state = made.here.at("/run/user/1000/openrc/options/aeon");
        fs::create_dir_all(&state).unwrap();
        fs::write(state.join("start_time"), "2026-12-25 10:00:00\n").unwrap();
        assert_eq!(
            made.does("status").unwrap().0,
            "installed and running since 2026-12-25 10:00:00, by OpenRC, as your own service\n"
        );
        // Its settings are the user's to change: they stay as they are.
        let conf = rc.join("conf.d/aeon");
        let changed = fs::read_to_string(&conf).unwrap() + "aeon_path='/x'\n";
        fs::write(&conf, &changed).unwrap();
        let (_, beside, _) = made.does("install").unwrap();
        assert!(beside.unwrap().contains("kept as you have it"));
        made.does("remove").unwrap();
        assert!(!init.exists());
        assert_eq!(fs::read_to_string(&conf).unwrap(), changed);
        assert_eq!(made.does("status").unwrap().0, "not installed\n");

        made.fails("rc-service");
        let why = made.does("install").unwrap_err().to_string();
        assert!(why.contains("--system"), "{why}");
        assert!(!init.exists());
    }

    #[test]
    fn what_root_takes_away_is_printed_and_stays_until_then() {
        let made = Computer::new("run/openrc");
        let own = &made.here.me;
        let plan: Plan = openrc::plan(&made.here, own, true).unwrap();
        for file in &plan.files {
            let path = made.here.at(&file.path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, &file.text).unwrap();
        }
        let (out, _, code) = made.does("remove --system").unwrap();
        assert_eq!(code, BY_HAND);
        assert_eq!(
            out,
            "# In a shell of root:\nrc-service aeon stop\nrc-update del aeon default\nrm /etc/init.d/aeon\nrm /etc/conf.d/aeon\n"
        );
        assert!(made.here.at("/etc/init.d/aeon").exists());
        assert!(!made.calls().iter().any(|call| call.contains("stop")));
    }

    /// The shell takes the script, and starts the program with its odd name,
    /// the user's home and path, and one word.
    #[test]
    fn a_plain_shell_reads_the_files_of_openrc_and_starts_the_program() {
        let dir = test_dir("service-sh");
        let at = |path: &str| dir.join(path).to_str().unwrap().to_owned();
        let (home, bin) = (at("zoë  m"), at("zoë  m/100% \"$x\" *o'k\\n;"));
        fs::create_dir_all(&bin).unwrap();
        let program = format!("{bin}/aeon");
        let fake = "#!/bin/sh\nprintf '%s\\n' \"$#\" \"$1\" \"$HOME\" \"$PATH\" \"$(/bin/pwd)\"\n";
        let make = "printf %s \"$1\" > \"$2\" && /bin/chmod 755 \"$2\"";
        assert!(sh(make, &[fake, &program]).0);
        let here = here(&dir, account("zoë", &home), &program);
        for system in [true, false] {
            // Only what is made is looked at, and not whether there are such.
            let plan = match system {
                true => openrc::plan(&here, &here.me, true).unwrap(),
                false => {
                    let made = Computer::new("run/openrc");
                    let mut own = here_like(&here);
                    own.search = made.here.search.clone();
                    openrc::plan(&own, &own.me, false).unwrap()
                }
            };
            let files = [at("init"), at("conf")];
            for (file, made) in files.iter().zip(&plan.files) {
                fs::write(file, &made.text).unwrap();
                assert!(sh("/bin/sh -n \"$1\"", &[file]).0, "{}", made.text);
            }
            // As OpenRC does it: the settings, the script, and both parts of
            // the command read once more.
            // What the user says there counts, but for the program: that is
            // the one that was installed last.
            let own = "respawn_delay=9; aeon_program=/old; . \"$1\"; echo $respawn_delay $retry; [ \"$aeon_program\" != /old ]";
            let (good, said) = sh(own, &[&files[0]]);
            assert!(good);
            assert_eq!(said, "9 TERM/15/KILL/5\n");
            let start = ". \"$2\"; . \"$1\"; eval $command $command_args";
            let (good, said) = sh(start, &[&files[0], &files[1]]);
            assert!(good, "{said}");
            let path = linux::path(&program, &home);
            let lines: Vec<_> = said.lines().collect();
            assert_eq!(lines, ["1", "serve", &home, &path, &home]);
        }
    }

    fn here_like(other: &Here) -> Here {
        here(&other.disk, other.me.clone(), &other.program)
    }

    /// Whatever stands in the settings, nothing starts as root.
    #[test]
    fn the_script_of_openrc_refuses_root_and_nobody() {
        let made = Computer::new("run/openrc");
        let plan = openrc::plan(&made.here, &made.here.me, true).unwrap();
        let init = made.dir.join("init");
        fs::write(&init, &plan.files[0].text).unwrap();
        let start = "eerror() { :; }; checkpath() { :; }; . \"$1\"; aeon_user=\"$2\"; start_pre";
        let good = |user: &str| sh(start, &[init.to_str().unwrap(), user]).0;
        for user in ["root", "root:wheel", "0", "", "no-such-account-here"] {
            assert!(!good(user), "{user}");
        }
        let (_, me) = sh("id -un", &[]);
        assert!(good(me.trim()));
    }

    /// The text that is printed for a shell makes the files as they are.
    #[test]
    fn what_is_printed_makes_the_same_files_when_it_is_pasted() {
        let dir = test_dir("service-paste");
        fs::create_dir_all(dir.join("run/systemd/system")).unwrap();
        let home = dir.join("o'k $x").to_str().unwrap().to_owned();
        let mut here = here(Path::new("/"), account("anna", &home), ODD);
        here.search.clear();
        let plan = systemd::plan(&here, &here.me, false);
        let made = &plan.files[0];
        // Only the part up to the commands of the manager.
        here.disk = dir.to_path_buf();
        let (out, ..) = linux::carry_out(&asks("print"), &here).unwrap();
        let (files, _) = out.split_once("systemctl --user daemon-reload").unwrap();
        assert!(sh(files, &[]).0, "{files}");
        assert_eq!(fs::read_to_string(&made.path).unwrap(), made.text);
    }
}

/// The entry at the sign-in, made up.
#[derive(Clone, Default)]
struct Entry(Rc<RefCell<Option<String>>>);

impl Entries for Entry {
    fn read(&self) -> io::Result<Option<String>> {
        Ok(self.0.borrow().clone())
    }
    fn write(&self, line: &str) -> io::Result<()> {
        *self.0.borrow_mut() = Some(line.into());
        Ok(())
    }
    fn delete(&self) -> io::Result<()> {
        *self.0.borrow_mut() = None;
        Ok(())
    }
}

const PROGRAM: &str = r"C:\Aeon\aeon.exe";

fn on_windows(program: &str, entry: &Entry) -> windows::Here {
    windows::Here {
        program: program.into(),
        account: r".\zoë".into(),
        entries: Box::new(entry.clone()),
        service: Ok(None),
        serves: None,
        elsewhere: false,
    }
}

#[test]
fn the_steps_for_windows_are_as_they_were_kept() {
    let entry = Entry::default();
    let odd = on_windows(r"C:\Users\zoë m\100% $x & o'k\aeon.exe", &entry);
    let print = |line: &str, here: &windows::Here| windows::carry_out(&asks(line), here).unwrap().0;
    kept!(&print("print", &odd), "windows-per-user.ps1");
    kept!(&print("print --sign-in", &odd), "windows-sign-in.ps1");
    let plain = on_windows(PROGRAM, &entry);
    kept!(&print("print --system", &plain), "windows-account.ps1");
    let other = print("print --system --user bea", &plain);
    assert!(other.contains(r"This account, .\bea,"));
    assert_eq!(windows::full("bea", Some("WORK")), r"WORK\bea");
    assert_eq!(windows::full(r"WORK\bea", None), r"WORK\bea");
    // The quotes that PowerShell takes for straight ones.
    let bent = on_windows("C:\\o\u{2019}k\\aeon.exe", &entry);
    let line = print("print --sign-in", &bent);
    assert!(line.contains("o\u{2019}\u{2019}k"), "{line}");
}

#[test]
fn a_path_that_windows_would_read_as_a_variable_is_refused() {
    let entry = Entry::default();
    let odd = on_windows(r"C:\%TEMP%\aeon.exe", &entry);
    for line in ["print", "print --system", "install --sign-in"] {
        let why = windows::carry_out(&asks(line), &odd).unwrap_err();
        assert!(why.to_string().contains("aeon install --to"), "{why}");
    }
    let long = on_windows(&format!(r"C:\{}\aeon.exe", "x".repeat(250)), &entry);
    assert!(windows::carry_out(&asks("print"), &long).is_ok());
    assert!(windows::carry_out(&asks("install --sign-in"), &long).is_err());
    assert!(entry.0.borrow().is_none());
}

#[test]
fn a_service_of_windows_is_left_to_an_administrator() {
    let entry = Entry::default();
    let mut here = on_windows(PROGRAM, &entry);
    for line in ["install", "install --system"] {
        let (out, beside, code) = windows::carry_out(&asks(line), &here).unwrap();
        assert_eq!(code, BY_HAND, "{line}");
        assert!(out.contains("sc.exe --% create"), "{out}");
        assert!(beside.unwrap().contains("only an administrator"));
    }
    assert!(entry.0.borrow().is_none());
    here.service = Ok(Some(Found {
        kind: PER_USER,
        command: format!("\"{PROGRAM}\" serve"),
        runs: false,
        since: None,
    }));
    for line in ["install", "install --system", "install --sign-in"] {
        assert!(windows::carry_out(&asks(line), &here).is_err(), "{line}");
    }
    let (out, beside, code) = windows::carry_out(&asks("remove"), &here).unwrap();
    assert!(out.contains("sc.exe delete Aeon"), "{out}");
    assert!(beside.unwrap().contains("only an administrator"));
    assert_eq!(code, BY_HAND);
    // Not one that somebody else made, or changed.
    here.service = Ok(Some(Found {
        command: format!("\"{PROGRAM}\" serve --more"),
        ..Found::default()
    }));
    let (out, beside, _) = windows::carry_out(&asks("remove"), &here).unwrap();
    assert!(out.is_empty(), "{out}");
    assert!(beside.unwrap().contains("stays"));
}

#[test]
fn the_entry_at_the_sign_in_is_made_and_taken_away_and_no_other_is() {
    let entry = Entry::default();
    let here = on_windows(PROGRAM, &entry);
    let does = |line: &str| windows::carry_out(&asks(line), &here);
    does("install --sign-in --dry-run").unwrap();
    assert!(entry.0.borrow().is_none());
    does("install --sign-in").unwrap();
    let line = format!("\"{PROGRAM}\" {APART}");
    assert_eq!(entry.0.borrow().as_deref(), Some(&*line));
    // It is not a service of the computer.
    does("remove --system").unwrap();
    does("remove --dry-run").unwrap();
    assert!(entry.0.borrow().is_some());
    let (out, ..) = does("remove").unwrap();
    assert!(out.starts_with("removed"), "{out}");
    assert!(entry.0.borrow().is_none());
    assert_eq!(does("remove").unwrap().0, "not installed\n");
    for other in [
        r"C:\Aeon\other.exe".to_owned(),
        format!("{line} --more"),
        format!("\"{PROGRAM}\" serve"),
    ] {
        entry.write(&other).unwrap();
        assert!(does("install --sign-in").is_err(), "{other}");
        assert!(does("remove").unwrap().1.unwrap().contains("stays"));
        assert_eq!(entry.0.borrow().as_deref(), Some(&*other));
    }
}

#[test]
fn the_status_on_windows_says_which_and_since_when() {
    let entry = Entry::default();
    let mut here = on_windows(PROGRAM, &entry);
    let status = |here: &windows::Here| windows::carry_out(&asks("status"), here).unwrap().0;
    // `aeon serve` at a terminal is no service.
    here.serves = Some("2026-12-25 10:00:00 UTC".into());
    assert_eq!(status(&here), "not installed\n");
    entry.write(&format!("\"{PROGRAM}\" {APART}")).unwrap();
    assert_eq!(
        status(&here),
        "installed and running since 2026-12-25 10:00:00 UTC, by the entry at your sign-in\n"
    );
    here.serves = None;
    assert!(status(&here).contains("not running"));
    for (kind, says) in [
        (PER_USER, "as a service of each account that signs in"),
        // That of one account carries another mark beside the kind.
        (PER_USER | 0x80, "as a service of each account"),
        (OWN, "as a service of the computer"),
    ] {
        here.service = Ok(Some(Found {
            kind,
            command: String::new(),
            runs: true,
            since: Some("2026-12-25 09:00:00 UTC".into()),
        }));
        let said = status(&here);
        assert!(said.contains(says), "{said}");
        assert!(said.contains("running since 2026-12-25 09:00:00 UTC, by Windows"));
    }
    // What begins at a sign-in is no service of the computer.
    let system = |here: &windows::Here| windows::carry_out(&asks("status --system"), here);
    assert!(system(&here).unwrap().0.contains("of the computer"));
    here.service.as_mut().unwrap().as_mut().unwrap().kind = PER_USER;
    assert_eq!(system(&here).unwrap().0, "not installed\n");
    here.service = Ok(None);
    assert_eq!(system(&here).unwrap().0, "not installed\n");
    here.service = Err(io::ErrorKind::PermissionDenied.into());
    assert!(windows::carry_out(&asks("status"), &here).is_err());
    // Where Windows does not say what is there nothing is taken away.
    assert!(windows::carry_out(&asks("remove"), &here).is_err());
    assert!(entry.0.borrow().is_some());
}
