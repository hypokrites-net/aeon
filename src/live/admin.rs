// SPDX-License-Identifier: BSD-3-Clause
//! Admin mode on the screen: F12, the word in the first line, and the bytes
//! that only the rights of the system show: sent and received, and what
//! reached a disk, by agent and by task. What reads them is behind
//! `observe::admin`; this file only shows them, in both looks, and has the
//! system asked for the rights when Aeon has none.
use super::{Snapshot, ask::Gate, interrupt};
use crate::{
    Lifetime,
    observe::{
        admin::{Bytes, Shown},
        helper::Asker,
    },
    words,
};
use std::io;

/// What F12 says before the first look.
pub(super) const EARLY: &str = "Aeon is still reading: F12 again in a moment";
/// What F12 says when it starts the readings, and when it stops them.
pub(super) const ON: &str = "Admin readings on";
#[cfg(windows)]
pub(super) const OFF: &str =
    "Admin readings stopped. Aeon keeps its administrator rights until it ends; F12 reads again";
#[cfg(not(windows))]
pub(super) const OFF: &str = "Admin readings stopped. Aeon keeps the rights it was started with until it ends; F12 reads again";
/// What F12 says in an Aeon without the rights: when the system is asked,
/// when it was asked and has no answer yet, and when the helper is ended.
pub(super) const ASKED: &str = "Admin mode: the system asks for the rights of a helper that only reads; all stays as it is until you answer";
pub(super) const OPEN: &str = "The system's question for admin mode is still open: answer it first";
pub(super) const ENDED: &str =
    "Admin mode off: the helper ends, and then nothing of Aeon has the rights of the system";
/// What F12 says where nothing can be asked for: a recording is shown, or
/// no look has said yet that the system may be asked.
pub(super) const NONE: &str =
    "Admin mode reads the processes of this computer: there is nothing to ask the system for here";
pub(super) const ENDING: &str = "Admin mode is being turned off: F12 again in a moment";
/// What stands above sudo's question, on the terminal that the view gave
/// back for it.
const SUDO: &str = "Aeon admin mode: sudo asks for a helper that only reads what needs root's rights. Aeon itself stays as it is. No password, or Ctrl+C, leaves all as it was.";
const NO_KEYS: &str = "the terminal's keys could not be left to sudo";
/// A resident Aeon has no terminal that sudo could ask on.
const NO_TERMINAL: &str = "sudo asks on a terminal, and this Aeon stays in the background without one. For F12, set screen.background = never, quit with q and start Aeon again";

/// Have the system ask for the rights of the helper (`Desk::ask`). On
/// Windows a thread waits for the answer, and the screen goes on. sudo
/// asks on this terminal: the view gives it back with `leave`, the keys'
/// thread reads nothing meanwhile, and `enter` takes it again. true: the
/// terminal was away.
pub(super) fn ask(
    asker: &std::sync::Arc<Asker>,
    gate: Option<&Gate>,
    leave: impl Fn(),
    enter: impl Fn() -> io::Result<()>,
) -> io::Result<bool> {
    if !asker.on_terminal() {
        asker.ask();
        return Ok(false);
    }
    let Some(gate) = gate else {
        asker.fail(NO_TERMINAL);
        return Ok(false);
    };
    // Two readers of one terminal would share what is typed.
    if !gate.park() {
        asker.fail(NO_KEYS);
        return Ok(false);
    }
    leave();
    println!("{SUDO}");
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            asker.ask();
            done.store(true, std::sync::atomic::Ordering::Release);
        });
        // Ctrl+Z stops sudo at its question: this Aeon stops with it, and
        // both go on together.
        while !done.load(std::sync::atomic::Ordering::Acquire) {
            if interrupt::take_suspend() {
                interrupt::stop_self();
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    });
    // A Ctrl+C at sudo's question was an answer to sudo.
    interrupt::forgive();
    let entered = enter();
    // What was typed for sudo and not taken by it is no key of the view's:
    // it is thrown away before the keys' thread reads again.
    super::ask::discard();
    gate.free();
    entered?;
    Ok(true)
}

impl Snapshot {
    /// F12. With the rights it stops the readings or starts them again, at
    /// the next look. Without them it has the system ask for a helper that
    /// has them, or ends that helper.
    pub(super) fn admin_key(&mut self) {
        if self.view.waiting {
            // Nothing was read yet, not even whether Aeon has the rights.
            self.view.said = Some(EARLY.into());
            return;
        }
        if !self.admin.held {
            return self.admin_helper();
        }
        let on = !self.admin.on;
        self.view.admin = Some(on);
        // What the screen says until a look has answered.
        (self.admin.on, self.admin.starting) = (on, on);
        self.admin.failed = None;
        self.view.said = Some(if on { ON } else { OFF }.into());
    }

    /// F12 in an Aeon without the rights. Nothing is asked here: the
    /// view's thread has the system ask after this key.
    fn admin_helper(&mut self) {
        let admin = &mut self.admin;
        let said = if admin.on {
            // The helper ends with its pipe.
            self.view.admin = Some(false);
            (admin.on, admin.starting) = (false, false);
            ENDED.into()
        } else if admin.asking || self.view.ask || self.view.admin == Some(true) {
            OPEN.into()
        } else if self.view.admin == Some(false) {
            // No look has ended the helper yet: no second one beside it.
            ENDING.into()
        } else if let Some(why) = &admin.cannot {
            // Why not here, and how to install Aeon so that it can.
            why.clone()
        } else if !admin.asks {
            NONE.into()
        } else {
            self.view.ask = true;
            ASKED.into()
        };
        self.view.said = Some(said);
    }

    /// The system was asked: the next look takes its answer, or waits for
    /// it.
    pub(super) fn asked(&mut self) {
        self.view.admin = Some(true);
        self.admin_asked(true);
    }

    /// What the screen says of a key that no look has answered yet. With
    /// the rights the readings are as asked; without them nothing is on
    /// before the system's question is answered.
    pub(super) fn admin_asked(&mut self, on: bool) {
        let admin = &mut self.admin;
        match admin.held || !on {
            true => (admin.on, admin.starting) = (on, on),
            false => (admin.asking, admin.failed) = (true, None),
        }
    }

    /// Whether the first line says `ADMIN`.
    pub(super) fn admin(&self) -> bool {
        self.admin.on
    }

    /// The processes of the tree a job is the first process of; else its own.
    pub(super) fn admin_pids(&self, pid: u32) -> Vec<u32> {
        let mut trees = self.agents.iter().flat_map(|f| f.trees.iter());
        match trees.find(|(id, _)| id.pid == pid) {
            Some((_, (_, tree))) => tree.members.iter().map(|m| m.pid).collect(),
            None => vec![pid],
        }
    }

    /// Every process of these trees.
    pub(super) fn admin_members(&self, ids: impl IntoIterator<Item = Lifetime>) -> Vec<u32> {
        let trees = self.agents.as_ref().map(|f| &f.trees);
        let members = |id: Lifetime| trees.and_then(|t| t.get(&id)).map(|(_, t)| &t.members);
        let all = ids.into_iter().filter_map(members).flatten();
        all.map(|m| m.pid).collect()
    }

    /// The lines under the events' one: what the agents move together or
    /// what the mode lacks here, and what an Aeon with the rights leaves
    /// unread.
    pub(super) fn admin_lines(&self) -> Vec<String> {
        let mut lines: Vec<_> = self.admin_line().into_iter().collect();
        if self.admin.held {
            let unread = "Tool versions, account figures and changed files";
            lines.push(format!("{unread}: {}", crate::rights::NOT_READ));
        }
        lines
    }

    fn admin_line(&self) -> Option<String> {
        let admin = &self.admin;
        if let Some(why) = &admin.failed {
            let why = why.replace(char::is_control, " ");
            return Some(match admin.held {
                true => format!("Admin readings did not start: {why}"),
                false => format!("Admin mode stays off, all as it was: {why}"),
            });
        }
        if admin.asking {
            return Some("Admin: waiting for the answer to the system's question".into());
        }
        if !self.admin() {
            return None;
        }
        if admin.starting {
            return Some("Admin  agents: reading...".into());
        }
        if !(admin.network || admin.disk) {
            let line = "Admin: events at once; the bytes of each program are not read here yet";
            return Some(line.into());
        }
        let trees = self.agents.iter().flat_map(|f| f.trees.keys().copied());
        let pids = self.admin_members(trees);
        // A print has one look only, and so no rate.
        let print = self.size.0 == 0 || self.size.1 == 0;
        let wait = (!print).then(|| "reading...".to_owned());
        let figures = rates(admin, pids).or(wait)?;
        let lacks = match (admin.network, admin.disk) {
            (false, _) => "  (the network's bytes are not read here)",
            (_, false) => "  (the disks' bytes are not read here)",
            _ => "",
        };
        Some(format!("Admin  agents: {figures}{lacks}"))
    }
}

/// `sent 12 KB/s  received 1.2 MB/s  disk read 0 KB/s  written 340 KB/s`
/// for these processes; None while there is no rate to show.
pub(super) fn rates(admin: &Shown, pids: impl IntoIterator<Item = u32>) -> Option<String> {
    let (now, _) = admin.of(pids).filter(|_| !admin.starting)?;
    let rate = |bytes: u64| admin.rate(bytes).map(words::rate);
    let mut words = Vec::new();
    if admin.network {
        words.push(format!("sent {}", rate(now.sent)?));
        words.push(format!("received {}", rate(now.received)?));
    }
    if admin.disk {
        words.push(format!("disk read {}", rate(now.read)?));
        words.push(format!("written {}", rate(now.written)?));
    }
    Some(words.join("  "))
}

/// What they moved since the readings began, for the details of a row: of
/// the processes it has now, not of those that left.
pub(super) fn sums(admin: &Shown, pids: impl IntoIterator<Item = u32>) -> Option<String> {
    let (_, sum) = admin.of(pids).filter(|_| !admin.starting)?;
    let size = |bytes: u64| words::gigabytes(bytes as f64);
    let Bytes {
        sent,
        received,
        read,
        written,
    } = sum;
    let mut words = Vec::new();
    if admin.network {
        words.push(format!("Sent {}  received {}", size(sent), size(received)));
    }
    if admin.disk {
        let (read, written) = (size(read), size(written));
        words.push(format!("Disk read {read}  written {written}"));
    }
    Some(words.join("  ") + "  (admin: by the processes it has now)")
}

#[cfg(test)]
pub(in crate::live) mod tests {
    use super::super::{
        keys,
        tests::{agents_fixture, shown},
    };
    use super::*;
    use std::path::Path;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    /// As a look gives it with the rights: 200 is Claude's task, 301 Codex's.
    pub(in crate::live) fn reading() -> Shown {
        let claude = Bytes {
            sent: 2_000_000,
            received: 6_000_000,
            read: 0,
            written: 1_000_000,
        };
        let codex = Bytes {
            sent: 400_000,
            received: 800_000,
            read: 200_000,
            written: 3_000_000,
        };
        // Somebody else's process, in the sum of all only.
        let other = Bytes {
            written: 4_000_000,
            ..Bytes::default()
        };
        let now = [(200, claude), (301, codex), (77, other)];
        Shown {
            held: true,
            on: true,
            network: true,
            disk: true,
            secs: 2.,
            all: Bytes {
                sent: 2_400_000,
                received: 6_800_000,
                read: 200_000,
                written: 8_000_000,
            },
            now: now.into(),
            sums: [(200, claude), (301, codex)].into(),
            ..Shown::default()
        }
    }

    fn press(s: &mut Snapshot) {
        let f12 = keys::code(keys::Act::Admin).unwrap();
        assert!(!s.handle(f12, Path::new("tests/fixtures/top")));
    }

    fn screen(admin: Shown) -> Snapshot {
        let mut s = agents_fixture();
        s.size = (120, 40);
        s.admin = admin;
        s
    }

    const CLAUDE: &str = "sent 1.0 MB/s  received 3.0 MB/s  disk read 0 KB/s  written 0.5 MB/s";
    const CODEX: &str = "sent 0.2 MB/s  received 0.4 MB/s  disk read 0.1 MB/s  written 1.5 MB/s";

    /// As a look gives it while a helper reads: this Aeon has no rights.
    fn helped() -> Shown {
        Shown {
            held: false,
            ..reading()
        }
    }

    /// As a look gives it in a normal Aeon that is installed so that the
    /// system may be asked.
    fn normal() -> Shown {
        Shown {
            asks: true,
            ..Shown::default()
        }
    }

    #[test]
    fn where_no_look_says_that_the_system_may_be_asked_f12_asks_nothing() {
        // A recording has no readings at all, and says nothing of them.
        let mut s = screen(Shown::default());
        press(&mut s);
        assert_eq!(s.view.said.as_deref(), Some(NONE));
        assert!(!s.view.ask);
        assert_eq!(s.view.admin, None);
        assert!(!s.admin.asking);
    }

    #[test]
    fn f12_twice_while_the_helper_ends_asks_for_no_second_one() {
        let mut s = screen(helped());
        s.admin.asks = true;
        press(&mut s);
        assert_eq!(s.view.admin, Some(false));
        // No look has taken the first key yet.
        press(&mut s);
        assert_eq!(s.view.said.as_deref(), Some(ENDING));
        assert!(!s.view.ask);
        assert_eq!(s.view.admin, Some(false));
    }

    #[test]
    fn without_the_rights_f12_has_the_system_asked_and_changes_nothing_before_the_answer() {
        let mut s = screen(normal());
        let before = shown(&s);
        assert!(before.last().unwrap().contains(" F12[ Admin ] "));
        press(&mut s);
        assert_eq!(s.view.said.as_deref(), Some(ASKED));
        // The view's thread is to have the system asked; no look is asked
        // for anything yet, and the screen has one line more.
        assert!(s.view.ask);
        assert_eq!(s.view.admin, None);
        assert!(!s.admin());
        let mut expected = before.clone();
        expected.insert(0, ASKED.into());
        expected.remove(expected.len() - 2);
        assert_eq!(shown(&s), expected);
        assert!(
            !before
                .iter()
                .any(|l| l.contains("ADMIN") || l.contains("sent "))
        );
        // A second F12 before it was asked does not ask twice.
        press(&mut s);
        assert_eq!(s.view.said.as_deref(), Some(OPEN));
        // Asked: the next look is to take the answer. Until then the
        // screen says that it waits, and not that the mode is on.
        s.view.ask = false;
        s.asked();
        assert_eq!(s.view.admin, Some(true));
        assert!(s.admin.asking && !s.admin());
        let rows = shown(&s);
        assert_eq!(
            rows[2],
            "Admin: waiting for the answer to the system's question"
        );
        assert!(!rows.iter().any(|l| l.contains("ADMIN")), "{rows:#?}");
        // F12 again while the question is open asks no second time.
        s.view.admin = None;
        press(&mut s);
        assert_eq!(s.view.said.as_deref(), Some(OPEN));
        assert!(!s.view.ask);
        assert_eq!(s.view.admin, None);
        // The line is gone with the next key.
        s.handle(b'j', Path::new("tests/fixtures/top"));
        assert_eq!(s.view.said, None);
    }

    #[test]
    fn a_refusal_leaves_all_as_it_was_with_one_line_that_says_so() {
        let plain = shown(&screen(Shown::default()));
        let refused = Shown {
            failed: Some("Windows' question was answered with no".into()),
            ..normal()
        };
        let mut s = screen(refused);
        let mut rows = shown(&s);
        assert_eq!(
            rows.remove(1),
            "Admin mode stays off, all as it was: Windows' question was answered with no"
        );
        rows.insert(rows.len() - 1, String::new());
        assert_eq!(rows, plain);
        // F12 asks again: nothing of the refusal is kept.
        press(&mut s);
        assert!(s.view.ask);
        s.view.ask = false;
        s.asked();
        assert_eq!(s.admin.failed, None);
    }

    #[test]
    fn where_aeon_is_not_installed_for_it_f12_says_why_and_asks_nothing() {
        let why = crate::observe::place::sentence(crate::observe::place::Open::Others(
            crate::observe::place::Part::Folder,
        ));
        let cannot = Shown {
            cannot: Some(why.clone()),
            ..Shown::default()
        };
        let mut s = screen(cannot);
        press(&mut s);
        assert_eq!(s.view.said.as_deref(), Some(why.as_str()));
        assert!(!s.view.ask);
        assert_eq!(s.view.admin, None);
        assert!(!s.admin.asking && !s.admin());
    }

    #[test]
    fn with_a_helper_the_screen_is_as_with_the_rights_and_f12_ends_it() {
        let mut s = screen(helped());
        let rows = shown(&s);
        assert!(rows[0].contains("ADMIN"), "{}", rows[0]);
        assert!(
            rows[1].starts_with("Admin  agents: sent 1.2 MB/s"),
            "{}",
            rows[1]
        );
        // Aeon itself has no rights: it reads all that it always read.
        assert!(!rows.iter().any(|l| l.contains("not read while")));
        press(&mut s);
        assert_eq!(s.view.said.as_deref(), Some(ENDED));
        assert_eq!(s.view.admin, Some(false));
        assert!(!s.view.ask);
        let rows = shown(&s);
        assert!(!rows.iter().any(|l| l.contains("ADMIN")), "{rows:#?}");
        assert!(!rows.iter().any(|l| l.contains("sent ")), "{rows:#?}");
    }

    #[test]
    fn a_look_from_before_the_key_does_not_say_that_a_helper_reads() {
        // Without the rights "on" is asked, not had.
        let mut s = screen(normal());
        s.admin_asked(true);
        assert!(s.admin.asking && !s.admin.on && !s.admin.starting);
        // Off is off at once, and with the rights on is on.
        let mut s = screen(helped());
        s.admin_asked(false);
        assert!(!s.admin.on && !s.admin.asking);
        let mut s = screen(Shown {
            held: true,
            ..Shown::default()
        });
        s.admin_asked(true);
        assert!(s.admin.on && s.admin.starting && !s.admin.asking);
    }

    #[test]
    fn with_the_rights_the_first_line_says_admin_and_f12_stops_and_starts() {
        let mut s = screen(reading());
        let head = |s: &Snapshot| shown(s)[0].replace("\x1b[1m", "<").replace("\x1b[22m", ">");
        assert!(
            head(&s).starts_with("Aeon  <ADMIN>  17 DEC 26  "),
            "{}",
            head(&s)
        );
        press(&mut s);
        assert_eq!(s.view.said.as_deref(), Some(OFF));
        assert_eq!(s.view.admin, Some(false));
        let rows = shown(&s);
        assert_eq!(rows[0], OFF);
        assert!(rows[1].starts_with("Aeon  17 DEC 26  "), "{}", rows[1]);
        assert!(!rows.iter().any(|l| l.contains("sent ")), "{rows:#?}");
        // The look answers: off, and nothing is counted any more.
        s.admin = Shown {
            held: true,
            ..Shown::default()
        };
        press(&mut s);
        assert_eq!(s.view.said.as_deref(), Some(ON));
        assert_eq!(s.view.admin, Some(true));
        let rows = shown(&s);
        assert!(rows[1].starts_with("Aeon  \x1b[1mADMIN\x1b[22m  17 DEC 26  "));
        // Until a look has answered, no figure of before the stop.
        assert_eq!(rows[2], "Admin  agents: reading...");
        assert!(!rows.iter().any(|l| l.contains("sent ")), "{rows:#?}");
        s.admin = reading();
        // A narrow screen keeps the word when the name and the date leave.
        s.view.said = None;
        for (width, starts) in [
            (44, "<ADMIN>  12:00 UTC  CPU"),
            (40, "<ADMIN>  12:00  CPU"),
            (36, "<ADMIN>  CPU"),
        ] {
            s.size = (width, 40);
            assert!(head(&s).starts_with(starts), "{width}: {}", head(&s));
        }
        // A print says it, too.
        s.size = (0, 0);
        assert!(
            head(&s).starts_with("Aeon  ADMIN  17 DEC 26"),
            "{}",
            head(&s)
        );
    }

    #[test]
    fn before_the_first_look_f12_does_not_say_that_the_rights_are_missing() {
        let mut s = screen(Shown::default());
        s.view.waiting = true;
        press(&mut s);
        assert_eq!(s.view.said.as_deref(), Some(EARLY));
        assert_eq!(s.view.admin, None);
    }

    #[test]
    fn the_bytes_stand_with_the_agents_each_provider_and_each_task() {
        let s = screen(reading());
        let rows = shown(&s);
        let at = |text: &str| rows.iter().position(|l| l.contains(text));
        // 200 and 301 together; 77 is nobody's agent.
        let all =
            "Admin  agents: sent 1.2 MB/s  received 3.4 MB/s  disk read 0.1 MB/s  written 2.0 MB/s";
        assert_eq!(rows[1], all);
        let provider = at("Claude (Anthropic)").unwrap();
        let task = at("T1505").unwrap();
        assert_eq!(rows[provider + 1].trim_start(), CLAUDE);
        assert_eq!(rows[task + 1].trim_start(), CLAUDE, "{rows:#?}");
        let task = at("T1400").unwrap();
        assert_eq!(rows[task + 1].trim_start(), CODEX, "{rows:#?}");
        // A task further in than its provider.
        let indent = |row: &str| row.len() - row.trim_start().len();
        assert!(indent(&rows[task + 1]) > indent(&rows[at("Codex (OpenAI)").unwrap() + 1]));
        // One for the agents, four providers with processes, five jobs with
        // processes of their own; none for an agent inside another's process.
        assert_eq!(rows.iter().filter(|l| l.contains("sent ")).count(), 10);
        let inside = at("T1505a").unwrap();
        assert!(!rows[inside + 1].contains("sent "), "{rows:#?}");
    }

    #[test]
    fn nothing_of_it_shows_while_the_readings_are_off() {
        let plain = shown(&screen(Shown::default()));
        for (held, on) in [(true, false), (false, false)] {
            let admin = Shown {
                held,
                on,
                ..reading()
            };
            // Counted bytes that nobody may show are not shown. With the
            // rights there is the one line on what is not read, no more.
            let mut rows = shown(&screen(admin));
            if held {
                assert!(rows.remove(1).starts_with("Tool versions"));
                rows.insert(rows.len() - 1, String::new());
            }
            assert_eq!(rows, plain, "{held} {on}");
        }
        // Before the second reading there is no rate yet.
        let first = Shown {
            secs: 0.,
            ..reading()
        };
        let rows = shown(&screen(first.clone()));
        assert_eq!(rows[1], "Admin  agents: reading...");
        assert!(!rows.iter().any(|l| l.contains("sent ")));
        // A print has no second reading to wait for.
        let mut print = screen(first);
        print.size = (0, 0);
        assert!(!shown(&print).iter().any(|l| l.contains("Admin")));
    }

    #[test]
    fn the_line_says_what_the_reader_lacks() {
        let line = |admin: Shown| shown(&screen(admin))[1].clone();
        let none = Shown {
            network: false,
            disk: false,
            ..reading()
        };
        assert_eq!(
            line(none),
            "Admin: events at once; the bytes of each program are not read here yet"
        );
        let disk = Shown {
            network: false,
            ..reading()
        };
        assert_eq!(
            line(disk),
            "Admin  agents: disk read 0.1 MB/s  written 2.0 MB/s  (the network's bytes are not read here)"
        );
        let failed = Shown {
            on: false,
            failed: Some("no\tsession".into()),
            ..reading()
        };
        assert_eq!(line(failed), "Admin readings did not start: no session");
    }

    #[test]
    fn an_aeon_with_the_rights_says_what_it_does_not_read() {
        let unread = "Tool versions, account figures and changed files: not read while Aeon has administrator rights";
        // With the readings on: under their line.
        let rows = shown(&screen(reading()));
        assert_eq!(rows[2], unread);
        // F12 stopped the readings; the rights stay, and so does the line.
        let off = Shown {
            held: true,
            ..Shown::default()
        };
        assert_eq!(shown(&screen(off))[1], unread);
        // Without the rights everything is read as before.
        let rows = shown(&screen(Shown::default()));
        assert!(!rows.iter().any(|l| l.contains("not read while")));
    }

    /// One screen of an Aeon that was started with the rights, as the view
    /// first shows it. `--nocapture` prints it.
    #[test]
    fn a_screen_started_with_the_rights() {
        let mut s = screen(reading());
        s.view.said = super::super::alone(true);
        s.events = Some("Events on (ETW)".into());
        let rows = shown(&s);
        assert_eq!(rows.len(), 40);
        assert!(rows[0].starts_with("With administrator rights Aeon starts no tool"));
        assert!(rows[1].contains("ADMIN"), "{}", rows[1]);
        assert_eq!(rows[2], "Events on (ETW)");
        assert!(rows[3].starts_with("Admin  agents: sent "), "{}", rows[3]);
        assert!(rows[4].ends_with("not read while Aeon has administrator rights"));
        assert!(rows[39].contains(" F12[ Admin ] "), "{}", rows[39]);
        for row in rows {
            let row = row.replace("\x1b[1m", "").replace("\x1b[22m", "");
            assert!(row.chars().count() <= 120, "{row}");
            println!("{row}");
        }
    }

    #[test]
    fn the_details_of_a_task_have_its_sums() {
        let mut s = screen(reading());
        s.view.selected = Some(super::super::jobs::Pick::Job(
            "Codex (OpenAI)".into(),
            "301".into(),
        ));
        s.handle(b'\r', Path::new("tests/fixtures/top"));
        let sums = "Sent 400 KB  received 800 KB  Disk read 200 KB  written 3 MB  (admin: by the processes it has now)";
        let rows = shown(&s);
        assert!(rows.iter().any(|l| l == sums), "{rows:#?}");
        s.admin = Shown::default();
        assert!(!shown(&s).iter().any(|l| l.contains("(admin")));
    }

    /// A made-up question: it says where it was put, and whether the keys
    /// were left alone then. Its answer is no.
    struct Question {
        terminal: bool,
        gate: Arc<Gate>,
        said: Arc<Mutex<Vec<String>>>,
    }

    fn step(said: &Mutex<Vec<String>>, what: &str, gate: &Gate) {
        let keys = match gate.is_closed() {
            true => "the keys left alone",
            false => "the keys read",
        };
        said.lock().unwrap().push(format!("{what}, {keys}"));
    }

    impl crate::observe::helper::Prompt for Question {
        fn refuses(&self) -> Option<String> {
            None
        }
        fn on_terminal(&self) -> bool {
            self.terminal
        }
        fn ask(&self) -> io::Result<crate::observe::helper::Line> {
            step(&self.said, "asked", &self.gate);
            Err(io::Error::other("no"))
        }
    }

    struct Asked {
        asker: Arc<Asker>,
        gate: Arc<Gate>,
        said: Arc<Mutex<Vec<String>>>,
    }

    fn question(terminal: bool) -> Asked {
        let gate = Arc::new(Gate::default());
        let said = Arc::<Mutex<Vec<String>>>::default();
        let question = Question {
            terminal,
            gate: gate.clone(),
            said: said.clone(),
        };
        Asked {
            asker: Asker::new(Box::new(question)),
            gate,
            said,
        }
    }

    /// A keys' thread with nothing typed, until `end` says so.
    fn keys(gate: &Arc<Gate>, end: &Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
        let (gate, end) = (gate.clone(), end.clone());
        std::thread::spawn(move || {
            let ready = || {
                std::thread::sleep(std::time::Duration::from_millis(1));
                match end.load(Ordering::Acquire) {
                    true => Err(io::ErrorKind::UnexpectedEof.into()),
                    false => Ok(false),
                }
            };
            super::super::ask::pump(&gate, ready, |_| Ok(0), |_| true);
        })
    }

    #[test]
    fn sudo_has_the_terminal_and_the_keys_to_itself_and_gives_both_back() {
        let _turn = interrupt::tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Asked { asker, gate, said } = question(true);
        let end = Arc::new(AtomicBool::new(false));
        let thread = keys(&gate, &end);
        let leave = || step(&said, "the screen put away", &gate);
        let enter = || {
            step(&said, "the screen back", &gate);
            Ok(())
        };
        // The terminal was away: the view draws every row again.
        assert!(ask(&asker, Some(&gate), leave, enter).unwrap());
        assert_eq!(
            *said.lock().unwrap(),
            [
                "the screen put away, the keys left alone",
                "asked, the keys left alone",
                "the screen back, the keys left alone",
            ]
        );
        // Only then the keys are the view's again.
        assert!(!gate.is_closed());
        end.store(true, Ordering::Release);
        thread.join().unwrap();
    }

    #[test]
    fn where_the_keys_cannot_be_left_alone_sudo_is_not_asked() {
        let _turn = interrupt::tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // No keys' thread says that it reads no more.
        let Asked { asker, gate, said } = question(true);
        let touched = || step(&said, "the screen", &gate);
        let entered = || {
            step(&said, "the screen", &gate);
            Ok(())
        };
        assert!(!ask(&asker, Some(&gate), touched, entered).unwrap());
        assert!(said.lock().unwrap().is_empty());
        assert!(!gate.is_closed());
        // The look hears why, in place of an answer.
        use crate::observe::admin::Source;
        let why = crate::observe::helper::Helper(asker).open().err().unwrap();
        assert_eq!(why.to_string(), NO_KEYS);
    }

    #[test]
    fn without_a_terminal_sudo_is_not_asked_and_another_question_is() {
        use crate::observe::admin::Source;
        // A resident Aeon: its window's terminal is another process's.
        let Asked { asker, gate, said } = question(true);
        let touched = || step(&said, "the screen", &gate);
        let entered = || {
            step(&said, "the screen", &gate);
            Ok(())
        };
        assert!(!ask(&asker, None, touched, entered).unwrap());
        assert!(said.lock().unwrap().is_empty());
        let why = crate::observe::helper::Helper(asker).open().err().unwrap();
        assert_eq!(why.to_string(), NO_TERMINAL);
        // One with a screen of its own needs no terminal.
        let Asked { asker, said, .. } = question(false);
        assert!(!ask(&asker, None, || {}, || Ok(())).unwrap());
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while said.lock().unwrap().is_empty() {
            assert!(std::time::Instant::now() < end, "not asked");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    fn a_question_on_a_screen_of_its_own_leaves_the_terminal_to_the_view() {
        let _turn = interrupt::tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Asked { asker, gate, said } = question(false);
        let touched = || step(&said, "the screen", &gate);
        let entered = || {
            step(&said, "the screen", &gate);
            Ok(())
        };
        // Asked from a thread of its own: the view goes on at once, with
        // its screen and its keys.
        assert!(!ask(&asker, Some(&gate), touched, entered).unwrap());
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while said.lock().unwrap().is_empty() {
            assert!(std::time::Instant::now() < end, "not asked");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(*said.lock().unwrap(), ["asked, the keys read"]);
    }
}
