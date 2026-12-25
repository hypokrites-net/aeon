// SPDX-License-Identifier: BSD-3-Clause
//! The view's loop with readers that answer only when a test says so. Nothing
//! here waits for a time to pass: the limit below only ends a test that fails.
use super::super::{
    cells::tests::{Term, same},
    delay::Delay,
    jobs::Pick,
    keys,
    tests::{agents_fixture, job},
};
use super::*;
use crate::run::acts::Deed;
use crate::run::condition::{Kind, Living, Member, Zombie};
use serde_json::json;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    thread::JoinHandle,
};

const LIMIT: Duration = Duration::from_secs(60);
/// More than any test needs: a view that draws without end fails it.
const DRAWS: usize = 500;
const CODEX: &str = "Codex (OpenAI)";
const CLAUDE: &str = "Claude (Anthropic)";
const F1: &str = "\x1bOP";
const F3: &str = "\x1bOR";
const F4: &str = "\x1bOS";
const F6: &str = "\x1b[17~";
const F7: &str = "\x1b[18~";

/// Each draw as it is written; the view waits until the test takes it.
struct Paper {
    text: Vec<u8>,
    drawn: SyncSender<String>,
}

impl Write for Paper {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.text.extend(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        let text = String::from_utf8(std::mem::take(&mut self.text)).unwrap();
        self.drawn.send(text).map_err(io::Error::other)
    }
}

struct Stage {
    send: SyncSender<Event>,
    drawn: Receiver<String>,
    looks: Receiver<Question>,
    beats: Receiver<Vec<Lifetime>>,
    errands: Receiver<Errand>,
    /// How often the system was to be asked for the rights of admin mode.
    asks: Arc<std::sync::atomic::AtomicUsize>,
    /// What the draws have made of a screen that is larger than any of them.
    paper: Term,
    size: Arc<Mutex<(u16, u16)>>,
    glass: Arc<Mutex<Glass>>,
    view: JoinHandle<(io::Result<()>, Snapshot)>,
}

/// The window as a test makes it.
#[derive(Default)]
struct Glass {
    /// The view ends with its window: nothing can be let go.
    alone: bool,
    away: bool,
    /// A new window, once, with its delay.
    new: Option<u32>,
    /// What its terminal says that it can show.
    face: Option<crate::resident::Face>,
    /// How often the view asked for its window.
    asked: usize,
}

#[test]
fn without_a_window_nothing_is_drawn_and_a_new_one_is_shown_all_of_it() {
    assert_eq!(pace(Duration::from_secs(2), true), Duration::from_secs(10));
    assert_eq!(pace(Duration::from_secs(10), true), Duration::from_secs(10));
    assert_eq!(
        pace(Duration::from_millis(200), false),
        Duration::from_millis(200)
    );
    let mut stage = Stage::shown(None, 200);
    // Where the view ends with its window, `b` says so and lets nothing go.
    stage.glass.lock().unwrap().alone = true;
    stage.keys("b");
    stage.until("ends with this window");
    assert!(!stage.glass.lock().unwrap().away);
    stage.glass.lock().unwrap().alone = false;
    for (size, delay, shown) in [((110, 38), 500, "500ms"), ((110, 38), 0, "500ms")] {
        // `b` lets the window go. What was under way may still be drawn.
        stage.keys("b");
        let end = Instant::now() + LIMIT;
        while !stage.glass.lock().unwrap().away {
            assert!(Instant::now() < end, "the window is still held");
            let _ = stage.drawn.try_recv();
        }
        stage.rounds(2, true);
        // From here on nothing is, whatever changes.
        *stage.size.lock().unwrap() = size;
        stage.rounds(3, false);
        // A window takes it: all of the frame, in its size and with its delay.
        stage.glass.lock().unwrap().new = Some(delay);
        stage.paper = Term::new((300, 100), same);
        stage.draw();
        let screen = stage.screen();
        assert!(screen.contains(CODEX) && screen.contains(shown), "{screen}");
        assert!(screen.contains("F10"), "{screen}");
    }
    stage.end();
}

#[test]
fn the_view_goes_on_until_it_is_answered_what_becomes_of_the_background() {
    for (answer, halts) in [("\r", 0), ("\x1b[B\ry", 1)] {
        let mut s = some();
        s.pauses.runs = vec![crate::run::pause::Run {
            id: "r9".into(),
            agent: "Builder".into(),
            task: "T-build".into(),
            wrapper: (900, 1),
            background: Some(PathBuf::from("logs").join("r9")),
            ..Default::default()
        }];
        s.reconcile();
        let mut stage = Stage::of(s, None);
        stage.until(CODEX);
        stage.keys("q");
        stage.until("1 run is alive in the background.");
        stage.keys(answer);
        for _ in 0..halts {
            // It stays until the run has been stopped.
            let Errand::Act(Deed::Halt, target, _) = stage.errand() else {
                panic!("no halt");
            };
            assert!(!stage.view.is_finished());
            let done = Done::Acted(Deed::Halt, target, Ok("ended".into()));
            stage.news(Event::Done(done));
        }
        let end = Instant::now() + LIMIT;
        while !stage.view.is_finished() {
            assert!(Instant::now() < end, "the view goes on after its answer");
            let _ = stage.drawn.try_recv();
        }
        assert!(stage.view.join().unwrap().0.is_ok());
    }
}

#[test]
fn each_window_is_shown_what_its_terminal_can_and_that_is_no_choice_of_the_user() {
    use crate::resident::Face;
    // As a view begins that no window has taken yet.
    let mut s = some();
    s.size = (100, 36);
    s.view.spare = Some(super::super::board::Board::new(
        super::super::panels::Depth::None,
    ));
    s.view.unplaced = true;
    s.reconcile();
    let dir = crate::scratch::test_dir("watch-face");
    let mut stage = Stage::of(s, Some(dir.to_path_buf()));
    stage.until(CODEX);
    let face = |colours| Face {
        colours,
        shade: 2,
        signs: true,
    };
    // What was drawn before the new window has it is not looked at.
    let meet = |stage: &mut Stage, face| {
        {
            let mut glass = stage.glass.lock().unwrap();
            (glass.face, glass.new) = (face, Some(0));
        }
        let end = Instant::now() + LIMIT;
        while stage.glass.lock().unwrap().new.is_some() {
            assert!(Instant::now() < end, "nobody takes the window");
            let _ = stage.drawn.try_recv();
        }
        stage.paper = Term::new((300, 100), same);
    };
    meet(&mut stage, Some(face(3)));
    stage.until("╭");
    // This one has no panels, and the next one has them again.
    meet(&mut stage, Some(face(0)));
    stage.when(|s| s.contains(CODEX) && !s.contains('╭'));
    meet(&mut stage, Some(face(1)));
    stage.until("╭");
    // One that says nothing changes nothing.
    meet(&mut stage, None);
    stage.until("╭");
    while let Ok(errand) = stage.errands.try_recv() {
        assert!(!matches!(errand, Errand::Keep(..)), "kept as a choice");
    }
    let s = stage.end();
    // There is no room for the fifth panel in this window, and nobody hid it.
    let shown = s.view.board.unwrap().shown;
    assert_eq!(shown, [true, true, true, true, false]);
    assert!(!dir.join("view.json").exists());
}

impl Stage {
    fn of(mut s: Snapshot, state: Option<PathBuf>) -> Self {
        let (send, events) = std::sync::mpsc::sync_channel(256);
        let (draw, drawn) = std::sync::mpsc::sync_channel(0);
        let (look, looks) = channel();
        let (beat, beats) = channel();
        let (errand, errands) = channel();
        let size = Arc::new(Mutex::new(s.size));
        let now = size.clone();
        let asks = Arc::<std::sync::atomic::AtomicUsize>::default();
        let asked = asks.clone();
        let glass = Arc::new(Mutex::new(Glass::default()));
        let (seen, parted, faced) = (glass.clone(), glass.clone(), glass.clone());
        let view = std::thread::spawn(move || {
            let desk = Desk {
                events,
                look: &|asked| look.send(asked).unwrap(),
                beat: &|shown| beat.send(shown).unwrap(),
                errand: &|e| errand.send(e).unwrap(),
                size: &|| *now.lock().unwrap(),
                signal: &|| None,
                suspend: &|| Ok(()),
                // As sudo's question: the terminal was away meanwhile.
                ask: &|| {
                    asked.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                    Ok(true)
                },
                logs: Path::new("tests/fixtures/top"),
                state: state.as_deref(),
                window: &|| {
                    let mut glass = seen.lock().unwrap();
                    glass.asked += 1;
                    match glass.new.take() {
                        Some(delay) => {
                            glass.away = false;
                            Seen::New(delay)
                        }
                        None if glass.away => Seen::Away,
                        None => Seen::Here,
                    }
                },
                part: &|| {
                    let mut glass = parted.lock().unwrap();
                    glass.away = !glass.alone;
                    glass.away
                },
                face: &|| faced.lock().unwrap().face,
            };
            let text = Vec::new();
            let mut paper = Paper { text, drawn: draw };
            let result = watch(&desk, &mut paper, &mut s);
            (result, s)
        });
        Self {
            send,
            drawn,
            looks,
            beats,
            errands,
            asks,
            paper: Term::new((300, 100), same),
            size,
            glass,
            view,
        }
    }

    /// Lets the view go round until it has asked for its window `times`
    /// more; nothing may be drawn meanwhile unless `drawing`.
    fn rounds(&self, times: usize, drawing: bool) {
        let asked = || self.glass.lock().unwrap().asked;
        let (from, end) = (asked(), Instant::now() + LIMIT);
        while asked() < from + times {
            assert!(Instant::now() < end, "the view stands still");
            match self.drawn.try_recv() {
                Ok(text) if !drawing => panic!("drawn without a window: {text:?}"),
                _ => std::thread::yield_now(),
            }
        }
    }

    /// The fixture on screen, and the look for the next figures under way.
    fn shown(state: Option<PathBuf>, delay: u32) -> Self {
        let mut s = some();
        s.view.delay = Delay::parse(&format!("{delay}ms")).unwrap();
        s.reconcile();
        let mut stage = Self::of(s, state);
        stage.until(CODEX);
        stage.looks.recv_timeout(LIMIT).unwrap();
        stage
    }

    fn news(&self, event: Event) {
        self.send.send(event).unwrap();
    }

    fn keys(&self, keys: &str) {
        for byte in keys.bytes() {
            self.news(Event::Byte(Ok(byte)));
        }
    }

    /// Take one draw.
    fn draw(&mut self) {
        let text = self.drawn.recv_timeout(LIMIT);
        let text = text.unwrap_or_else(|_| panic!("nothing drawn; last:\n{}", self.screen()));
        // The terminal's own colours come with a draw and are none of it.
        let mut rest = text.as_str();
        while let Some((cells, colours)) = rest.split_once("\x1b]") {
            self.paper.feed(cells);
            rest = colours.split_once("\x1b\\").map_or("", |(_, rest)| rest);
        }
        self.paper.feed(rest);
    }

    fn screen(&self) -> String {
        let rows = self.paper.rows();
        let rows: Vec<_> = rows.iter().map(|row| row.trim_end()).collect();
        rows.join("\n").trim_end().to_owned()
    }

    /// Draws until the screen is as the test says.
    fn when(&mut self, what: impl Fn(&str) -> bool) {
        for _ in 0..DRAWS {
            if what(&self.screen()) {
                return;
            }
            self.draw();
        }
        panic!("{DRAWS} draws and not one as expected:\n{}", self.screen());
    }

    fn until(&mut self, text: &str) {
        self.when(|s| s.contains(text));
    }

    /// The next look asked for; the view may stand before a draw until then.
    fn look(&mut self) -> Question {
        for _ in 0..DRAWS {
            if let Ok(asked) = self.looks.try_recv() {
                return asked;
            }
            self.draw();
        }
        panic!("no look");
    }

    fn errand(&self) -> Errand {
        self.errands.recv_timeout(LIMIT).unwrap()
    }

    fn end(self) -> Snapshot {
        self.news(Event::End);
        // It may stand before a draw nobody takes.
        drop(self.drawn);
        self.view.join().unwrap().1
    }
}

/// The fixture's agents; Codex' task runs under an `aeon run`.
fn some() -> Snapshot {
    let mut s = agents_fixture();
    s.size = (120, 40);
    s.view.actions = true;
    s.living = vec![Living {
        run: "r1".into(),
        task: "T1400".into(),
        agent: "Codex".into(),
        wrapper: 300,
        dir: PathBuf::from("logs").join("r1"),
        members: vec![Member::outside(301, 1, "codex.exe", None)],
        ..Living::default()
    }];
    s
}

fn selected(screen: &str) -> Option<&str> {
    let mark = |l: &&str| l.trim_start().starts_with('>');
    screen.lines().find(mark)
}

#[test]
fn everything_works_while_a_look_hangs_whatever_the_delay() {
    for delay in [100, 10_000] {
        let mut stage = Stage::shown(None, delay);
        let first = selected(&stage.screen()).unwrap().to_owned();
        // Down, the menu, its highlight, the help, a fold, a search, details.
        stage.keys("jj");
        stage.when(|s| selected(s).is_some_and(|l| l != first));
        stage.keys(F3);
        stage.until("Freeze");
        let menu = |s: &str| s.lines().find(|l| l.contains("Freeze")).map(str::to_owned);
        let line = menu(&stage.screen());
        stage.keys("\x1b[C");
        stage.when(|s| menu(s).is_some() && menu(s) != line);
        // View in its place: sort, collapse, expand.
        stage.keys(F4);
        stage.until("Sort by CPU: off");
        stage.keys(F6);
        stage.until("Sort by CPU: on");
        stage.keys(F7);
        stage.until("[+] ");
        stage.keys("\x1b[19~");
        stage.when(|s| !s.contains("[+] "));
        stage.keys(F4);
        stage.when(|s| !s.contains("Expand tree"));
        stage.keys(F1);
        stage.until("Aeon keys");
        stage.keys(F1);
        stage.until("AGENT PROVIDER");
        stage.keys("p");
        stage.until("[+] ");
        stage.keys("p");
        stage.when(|s| !s.contains("[+] "));
        stage.keys("/co");
        stage.until("Search /co_");
        // The Escape key alone, told from a sequence by the pause after it.
        stage.keys("\x1b");
        stage.when(|s| !s.contains("Search /"));
        stage.keys("+");
        let more = Delay::parse(&format!("{delay}ms")).unwrap().longer();
        stage.until(&format!("- {more} +"));
        assert!(stage.looks.try_recv().is_err(), "one look at a time");
        assert!(stage.beats.try_iter().count() <= 1);
        stage.end();
    }
}

#[test]
fn what_an_act_did_shows_at_once_whatever_the_delay() {
    for delay in [100, 10_000] {
        let mut stage = Stage::shown(None, delay);
        // On the run's own row.
        stage.keys("/codex\r\x1b[F");
        stage.when(|s| selected(s).is_some_and(|l| l.contains("T1400")));
        stage.keys(F7);
        stage.keys("\r");
        stage.until("Halt T1400 by Codex? y/n");
        stage.keys("y");
        stage.until("Halting T1400 by Codex");
        let Errand::Act(Deed::Halt, run, _) = stage.errand() else {
            panic!("not a halt");
        };
        // It goes on, and the keys, too; a second yes asks nobody.
        stage.keys(F3);
        // The message moves above the header when the menu closes.
        // F9 remains on the main bar for pause.
        stage.when(|s| {
            s.lines()
                .take(2)
                .any(|l| l.contains("Halting T1400 by Codex"))
                && s.contains("F9")
        });
        stage.keys(F7);
        stage.keys("\ry");
        stage.until("Still busy with that one");
        assert!(stage.errands.try_recv().is_err());
        stage.news(Event::Done(Done::Acted(
            Deed::Halt,
            run,
            Ok("T1400: halted".into()),
        )));
        stage.until("T1400: halted");
        stage.when(|s| selected(s).is_some_and(|l| l.contains("  stopped  ")));
        assert!(stage.looks.try_recv().is_err(), "without a new look");
        // The look that was under way does not know of it yet; then one that
        // does is asked for at once, with a new scan of the runs.
        let mut old = some();
        old.now += chrono::Duration::hours(1);
        stage.news(Event::Look(Ok(Box::new(old))));
        stage.until("13:00:0");
        assert!(selected(&stage.screen()).unwrap().contains("  stopped  "));
        // What this key draws comes after what the view asked for before.
        stage.keys("p");
        stage.until("[+] ");
        assert!(
            stage.looks.try_recv().unwrap().renew,
            "at once, with a scan"
        );
        let s = stage.end();
        assert!(s.view.doing.is_empty());
    }
}

#[test]
fn keys_that_wait_are_one_redraw() {
    let mut s = some();
    s.reconcile();
    let picks = s.picks();
    let mut stage = Stage::of(s, None);
    // The view stands before its first draw until the test takes it.
    stage.keys("jjjj?");
    stage.keys("?k");
    stage.draw();
    stage.draw();
    assert!(!stage.screen().contains("Aeon keys"));
    stage.news(Event::End);
    // Its end drops the other side: no further draw came.
    assert!(stage.drawn.recv_timeout(LIMIT).is_err());
    let s = stage.view.join().unwrap().1;
    assert_eq!(s.view.selected.as_ref(), Some(&picks[3]));
}

#[test]
fn a_key_after_a_new_size_is_drawn_in_that_size() {
    let mut s = some();
    s.reconcile();
    let mut stage = Stage::of(s, None);
    // The view stands before its first draw until the test takes it.
    *stage.size.lock().unwrap() = (40, 12);
    stage.keys("j");
    stage.draw();
    assert!(stage.screen().contains("17 DEC 26"));
    stage.draw();
    assert!(!stage.screen().contains("17 DEC 26"), "{}", stage.screen());
    assert_eq!(stage.end().size, (40, 12));
}

/// The next look has other rows above the selected one.
fn grown() -> Snapshot {
    let mut next = some();
    let row = next.live.iter().find(|r| r.pid == 301).unwrap().clone();
    for pid in 1..=5 {
        next.live.push(crate::instances::LiveRow {
            pid,
            task: Some(format!("T9{pid}")),
            start: "2026-12-17T01:00:00Z".into(),
            ..row.clone()
        });
    }
    next.zombies = vec![Zombie {
        kind: Kind::Leftover,
        run: "z".into(),
        task: "T9".into(),
        agent: "Codex".into(),
        start: 0,
        why: "because".into(),
        members: Vec::new(),
        dir: None,
    }];
    next
}

#[test]
fn a_new_look_changes_nothing_the_user_did() {
    let logs = Path::new("tests/fixtures/top");
    let ready = |keys: &[u8]| {
        let mut s = some();
        s.size = (120, 12);
        s.view.selected = Some(job(CODEX, "301"));
        s.view.follow = true;
        s.reconcile();
        s.settle();
        for key in keys {
            assert!(!s.handle(*key, logs));
        }
        s.settle();
        s
    };
    let row = |s: &Snapshot| {
        render(s)
            .0
            .lines()
            .find(|l| l.contains("T1400"))
            .map(str::to_owned)
    };
    // The cursor, by what it stands on.
    let mut s = ready(b"");
    let before = s.picks().iter().position(|p| *p == job(CODEX, "301"));
    s.swap(grown(), false, logs);
    s.settle();
    assert_eq!(s.view.selected, Some(job(CODEX, "301")));
    assert_ne!(
        s.picks().iter().position(|p| *p == job(CODEX, "301")),
        before
    );
    assert!(
        row(&s).unwrap().contains('>'),
        "on screen: {}",
        render(&s).0
    );
    // The open menu and its highlight.
    let mut s = ready(&[keys::code(keys::Act::Halt).unwrap()]);
    let menu = s.view.menu.clone();
    assert!(menu.is_some());
    s.swap(grown(), false, logs);
    assert_eq!(s.view.menu, menu);
    // The question asks about the same run.
    let mut s = ready(&[keys::code(keys::Act::Halt).unwrap(), b'\r']);
    s.swap(grown(), false, logs);
    assert_eq!(s.question().unwrap(), "Halt T1400 by Codex? y/n");
    // What F12 asked for, until a look has heard of it.
    let f12 = keys::code(keys::Act::Admin).unwrap();
    let with_rights = || {
        let mut next = grown();
        next.admin = super::super::admin::tests::reading();
        next
    };
    let mut s = ready(b"");
    s.swap(with_rights(), false, logs);
    assert!(s.admin());
    s.handle(f12, logs);
    assert_eq!((s.view.admin, s.admin()), (Some(false), false));
    s.swap(with_rights(), false, logs);
    assert!(!s.admin(), "a look from before the key");
    // Asked, the look answers for itself.
    s.view.admin = None;
    s.swap(with_rights(), false, logs);
    assert!(s.admin());
    // A search being typed, and folds.
    let mut s = ready(b"/cod");
    s.swap(grown(), false, logs);
    assert_eq!((s.view.filter.as_str(), s.view.editing), ("cod", true));
    let mut s = ready(b" ");
    s.swap(grown(), false, logs);
    assert!(s.view.folded.contains(CODEX));
    assert_eq!(s.view.selected, Some(Pick::Provider(CODEX.into())));
    // The place, after scrolling away from the row.
    let mut s = ready(b"KK");
    let at = s.offset;
    s.swap(grown(), false, logs);
    s.settle();
    assert_eq!((s.offset, s.view.follow), (at, false));
    // The help, and where the list stood behind it.
    let mut s = ready(b"JJJ");
    let at = s.offset;
    for key in *b"?jjj" {
        s.handle(key, logs);
        s.settle();
    }
    assert_ne!(at, 3);
    s.swap(grown(), false, logs);
    s.settle();
    assert_eq!((s.view.help, s.offset), (Some(3), at));
    // Details stay open, with this look's figures.
    let mut s = ready(b"\r");
    s.swap(grown(), false, logs);
    let detail = s.view.detail.as_ref().unwrap();
    assert!(detail.iter().any(|l| l.contains("T1400")), "{detail:?}");
}

#[test]
fn details_open_at_once_and_get_what_the_logs_say_later() {
    let mut stage = Stage::shown(None, 10_000);
    stage.keys("/codex\r\x1b[F");
    stage.when(|s| selected(s).is_some_and(|l| l.contains("T1400")));
    stage.keys("\r");
    stage.when(|s| s.contains("Kind T1400") && s.contains("reading..."));
    let Errand::Actions(agent, logs) = stage.errand() else {
        panic!("not the logs");
    };
    assert_eq!(logs, Path::new("tests/fixtures/top"));
    // What its run prints is asked for beside them.
    let Errand::Printed(dir) = stage.errand() else {
        panic!("not the output");
    };
    assert_eq!(dir, Path::new("logs").join("r1"));
    let lines = [vec!["one line".into()], Vec::new()];
    stage.news(Event::Done(Done::Printed(dir, lines)));
    stage.when(|s| s.contains("one line") && s.contains("reading..."));
    stage.news(Event::Done(Done::Actions(agent, vec!["one action".into()])));
    stage.when(|s| s.contains("one action") && !s.contains("reading..."));
    // A look asks for them again, and until then the last ones stand.
    stage.news(Event::Look(Ok(Box::new(some()))));
    assert!(matches!(stage.errand(), Errand::Actions(..)));
    let mut s = stage.end();
    let detail = |s: &Snapshot| s.view.detail.clone().unwrap().join("\n");
    assert!(detail(&s).contains("one action"), "{}", detail(&s));
    // Those of another agent are not this one's.
    s.view.selected = Some(job(CLAUDE, "200"));
    s.load_detail(Path::new("logs"));
    let other = detail(&s);
    assert!(other.contains("reading...") && !other.contains("one action"));
}

/// A state folder with one failed run of Codex.
fn failed(name: &str) -> crate::scratch::Scratch {
    let root = crate::scratch::test_dir(name);
    std::fs::create_dir_all(crate::store::ledger_dir(&root)).unwrap();
    let end = json!({"event":"end","agent":"Codex","model":"m","run_id":"old",
        "ts":"2026-12-17T11:59:00Z","cause":"failed","cause_line":"wrong settings"});
    std::fs::write(crate::store::records_file(&root), format!("{end}\n")).unwrap();
    // On Linux the first decision would make a key, on the terminal.
    crate::identity::first_person(&root, &*crate::sign::system(&root)).unwrap();
    root
}

#[test]
fn a_strike_shows_on_its_row_before_the_next_look_and_stays() {
    let root = failed("watch-strike");
    let logs = root.join("logs");
    let mut s = some();
    s.strikes = crate::strike::Strikes::load(&root).unwrap();
    let before = s.strikes.clone();
    s.view.selected = Some(Pick::Provider(CODEX.into()));
    for key in *b"fwrong\r" {
        s.handle(key, &logs);
    }
    assert!(render(&s).0.contains("Saving..."));
    // It is on its way: what is typed now changes nothing.
    s.handle(b'x', &logs);
    s.handle(b'\r', &logs);
    let mut errands = s.errands();
    assert_eq!(errands.len(), 1);
    assert!(
        s.done(errands.remove(0).run(), Instant::now()),
        "a look may be older"
    );
    let frame = render(&s).0;
    assert!(s.view.form.is_none() && s.strikes.has("old"));
    assert!(
        frame.contains("Struck old") && frame.contains("Feedback saved for old"),
        "{frame}"
    );
    // The look under way was made before; the one after it knows.
    let mut next = some();
    next.strikes = before;
    s.swap(next, true, &logs);
    assert!(render(&s).0.contains("Struck old"));
    // One that fails says why, in the form or, when that is closed, above.
    for close in [false, true] {
        s.view.selected = Some(Pick::Provider(CODEX.into()));
        s.handle(b'f', &logs);
        s.handle(b'\r', &logs);
        assert_eq!(s.errands().len(), 1);
        if close {
            s.handle(keys::ESC, &logs);
        }
        let no = io::Error::other("disk full");
        s.done(Done::Feedback("old".into(), Err(no)), Instant::now());
        let frame = render(&s).0;
        assert!(frame.contains("Feedback for old: disk full"), "{frame}");
        assert_eq!(s.view.form.is_none(), close);
        s.view.form = None;
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// What was chosen shows in this view at once. When it can't be kept, the next
/// start does not have it, and that is said.
#[test]
fn a_choice_that_was_not_kept_is_not_passed_over() {
    let root = crate::scratch::test_dir("watch-not-kept");
    let choice = || Choices {
        delay: Delay::parse("700ms"),
        ..Default::default()
    };
    let mut s = some();
    s.done(
        Errand::Keep(root.to_path_buf(), choice()).run(),
        Instant::now(),
    );
    assert_eq!(s.view.said, None);
    // A file stands where the folder should be.
    let no = root.join("file");
    std::fs::write(&no, "").unwrap();
    s.done(Errand::Keep(no, choice()).run(), Instant::now());
    let frame = render(&s).0;
    assert!(
        frame.contains("Not saved, the next start of the view"),
        "{frame}"
    );
}

#[test]
fn a_look_from_before_a_strike_does_not_take_it_back() {
    let root = failed("watch-before");
    let mut old = some();
    old.strikes = crate::strike::Strikes::load(&root).unwrap();
    let mut stage = Stage::shown(None, 10_000);
    let args = json!({"run_ids": ["old"], "reason": "wrong", "fault": "setup"});
    let saved = super::super::feedback::save(&root, crate::strike::STRIKE, args);
    // It is saved while the look is under way.
    stage.news(Event::Done(Done::Feedback("old".into(), saved)));
    stage.until("Struck old");
    old.now += chrono::Duration::seconds(30);
    stage.news(Event::Look(Ok(Box::new(old))));
    stage.until("12:00:30");
    assert!(stage.screen().contains("Struck old"), "{}", stage.screen());
    // The next one is asked for at once, and what it says holds.
    assert!(stage.looks.recv_timeout(LIMIT).unwrap().renew);
    let mut new = some();
    new.now += chrono::Duration::seconds(31);
    stage.news(Event::Look(Ok(Box::new(new))));
    stage.until("12:00:31");
    assert!(!stage.screen().contains("Struck old"));
    stage.end();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_counts_of_a_look_from_before_a_strike_leave_that_run_out() {
    let mut s = some();
    let before = super::super::outcomes::tests::day(s.now, [0, 1, 0, 0]);
    let strike = json!({"event": "strike", "run_id": "failed-0000", "reason": "wrong"});
    s.strikes = std::sync::Arc::new(crate::strike::Strikes::from_events(&[strike]));
    for (stale, said) in [
        (true, "landed 0  failed 0  left out 1"),
        (false, "landed 0  failed 1"),
    ] {
        let mut next = some();
        next.outcomes = before.clone();
        s.swap(next, stale, Path::new("logs"));
        let counts = s.counts().into_iter().map(|(_, text)| text);
        assert_eq!(counts.collect::<Vec<_>>().join("  "), said);
    }
}

#[test]
fn the_list_behind_the_window_stays_where_it_is() {
    let mut s = some();
    s.outcomes = super::super::outcomes::tests::day(s.now, [3, 0, 0, 0]);
    let logs = Path::new("logs");
    s.handle(b'n', logs);
    s.place(5);
    assert_eq!(s.offset, 0);
    // Its details have lines of their own to scroll.
    s.handle(b'\r', logs);
    s.place(5);
    let window = s.view.window.as_ref().unwrap();
    assert_eq!((s.offset, window.offset), (0, 5));
    s.handle(b'n', logs);
    s.place(5);
    assert_eq!(s.offset, 5);
}

#[test]
fn a_look_from_before_a_freeze_does_not_take_it_back() {
    let mut s = some();
    let run = Target::Run("r1".into(), PathBuf::from("logs").join("r1"));
    let done = Done::Acted(Deed::Freeze, run, Ok("T1400: frozen".into()));
    assert!(s.done(done, Instant::now()));
    for (stale, frozen) in [(true, true), (false, false)] {
        s.swap(some(), stale, Path::new("logs"));
        assert_eq!(s.frozen(301), frozen);
    }
}

#[test]
fn the_delay_is_kept_off_the_views_thread_and_at_its_end() {
    let root = crate::scratch::test_dir("watch-delay");
    let mut stage = Stage::shown(Some(root.to_path_buf()), 1000);
    stage.keys("+++");
    stage.until("- 1300ms +");
    let first = stage.errand();
    assert!(matches!(&first, Errand::Keep(dir, _) if *dir == *root));
    stage.keys("-");
    stage.until("- 1200ms +");
    // One at a time; then what was chosen meanwhile.
    assert!(stage.errands.try_recv().is_err());
    stage.news(Event::Done(first.run()));
    stage.errand().run();
    stage.keys("--");
    stage.until("- 1000ms +");
    stage.end();
    assert_eq!(Choices::kept(&root).delay, Delay::parse("1000ms"));
    std::fs::remove_dir_all(root).unwrap();
}

/// The file has it already: a line for each provider would be too much, and
/// a second place for the delay.
#[test]
fn what_a_setting_changed_is_not_kept_once_more() {
    use crate::settings::tests::{set_variable, trial};
    let root = crate::scratch::test_dir("watch-settings");
    let _trial = trial(&root, "[screen]\nminutes = 20\n");
    for name in ["HOME", "LOCALAPPDATA"] {
        set_variable(name, Some(root.as_os_str().to_owned()));
    }
    let mut stage = Stage::shown(Some(root.join("state")), 1000);
    stage.keys("+");
    stage.until("- 1100ms +");
    // This one is still under way when the settings change.
    let kept = stage.errand().run();
    for (name, value) in [("screen.minutes", "25"), ("screen.delay", "3s")] {
        let set = Errand::Settings(Some((name, Some(value.into())))).run();
        stage.news(Event::Done(set));
    }
    stage.until("- 3000ms +");
    stage.news(Event::Done(kept));
    stage.keys("?");
    stage.until("Aeon keys");
    assert!(stage.errands.try_recv().is_err());
    // And once more with nothing under way.
    stage.keys("?");
    let set = Errand::Settings(Some(("screen.delay", Some("4s".into())))).run();
    stage.news(Event::Done(set));
    stage.until("- 4000ms +");
    assert!(stage.errands.try_recv().is_err());
    let s = stage.end();
    assert_eq!(s.view.accounts.minutes[CODEX], 25);
    let kept = Choices::kept(&root.join("state"));
    assert_eq!(kept.delay, Delay::parse("1100ms"));
    assert_eq!(kept.minutes, BTreeMap::new());
    let file = std::fs::read_to_string(root.join(".aeonrc")).unwrap();
    assert!(file.contains("\nminutes = 25\n") && file.contains("\ndelay = 4000ms\n"));
    assert!(!file.contains("minutes-codex = "), "{file}");
}

#[test]
fn account_figures_are_read_off_the_views_thread_and_counted_down() {
    let root = crate::scratch::test_dir("watch-accounts");
    let mut s = some();
    s.view.delay = Delay::parse("10s").unwrap();
    s.view.accounts = super::super::accounts::Accounts::new(Instant::now(), BTreeMap::new());
    s.reconcile();
    let mut stage = Stage::of(s, Some(root.to_path_buf()));
    let row = |s: &str, name: &str| {
        let line = s.lines().find(|l| l.contains(name));
        line.unwrap_or_default().to_owned()
    };
    stage.until("REFRESH");
    let mut open: Vec<_> = (0..3).map(|_| stage.errand()).collect();
    assert!(matches!(&open[0], Errand::Ask(CODEX, _, state) if *state == *root));
    assert!(!stage.looks.recv_timeout(LIMIT).unwrap().renew);
    // All three hang, and the keys do not.
    stage.keys("?");
    stage.until("Aeon keys");
    stage.keys("?");
    stage.when(|s| row(s, CODEX).contains("reading"));
    // One answers: what it found goes with a look that is asked for at once,
    // and its countdown goes on by the second, whatever the delay is.
    let found = crate::sessions::Quota {
        agent: "Codex".into(),
        window: "weekly".into(),
        used_pct: 43.,
        resets_at: None,
        observed_at: "2026-12-17T12:00:00Z".into(),
        source: "test".into(),
        unavailable_since: None,
        probe_failed_at: None,
    };
    let answer = super::super::accounts::Answer::Read(vec![found]);
    stage.news(Event::Done(Done::Asked(CODEX, answer)));
    let counts = |s: &str| row(s, CODEX).contains("30:00") || row(s, CODEX).contains("29:");
    stage.when(counts);
    stage.news(Event::Look(Ok(Box::new(some()))));
    let look = stage.look();
    assert!(look.renew, "not the one that the delay asks for");
    assert_eq!(look.found[0].used_pct, 43.);
    // Nothing else is under way that would draw.
    let first = row(&stage.screen(), CODEX);
    stage.when(|s| counts(s) && row(s, CODEX) != first);
    assert!(row(&stage.screen(), "Grok (xAI)").contains("reading"));
    assert!(stage.errands.try_recv().is_err(), "one at a time");
    // F5 asks it again; the choice of minutes is kept.
    stage.keys("\x1b[15~");
    stage.until("Reading the account figures");
    assert!(matches!(stage.errand(), Errand::Ask(CODEX, ..)));
    stage.keys("/codex\r>");
    stage.until("every 31 minutes");
    let kept = stage.errand();
    assert!(matches!(&kept, Errand::Keep(..)));
    stage.news(Event::Done(kept.run()));
    stage.keys(">");
    stage.until("every 32 minutes");
    open.clear();
    stage.end();
    let kept = Choices::kept(&root);
    assert_eq!((kept.delay, kept.minutes[CODEX]), (None, 32));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_question_waits_for_the_answer_and_makes_up_for_nothing() {
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    let every = Duration::from_millis(100);
    let mut turn = Turn::default();
    assert!(turn.begin(at(0), every));
    // Open for ten times as long: none is asked meanwhile, then one.
    for ms in [0, 100, 250, 1000] {
        assert!(!turn.begin(at(ms), every), "{ms}");
        assert_eq!(turn.left(at(ms), every), Duration::MAX);
    }
    assert_eq!(turn.late(at(100), every), None);
    assert_eq!(turn.late(at(300), every), Some(Duration::from_millis(300)));
    turn.end(at(1000));
    assert_eq!(turn.late(at(1001), every), Some(Duration::from_secs(1)));
    assert!(turn.begin(at(1001), every));
    turn.end(at(1010));
    assert_eq!(turn.late(at(1011), every), None);
    assert!(!turn.begin(at(1100), every));
    assert_eq!(turn.left(at(1050), every), Duration::from_millis(51));
    assert!(turn.begin(at(1101), every));
    turn.end(at(1102));
    // Another delay counts from the last question.
    assert!(!turn.begin(at(1150), every));
    assert!(turn.begin(at(1151), every / 2));
}

#[test]
fn a_short_delay_does_not_hurry_the_looks() {
    let ms = Duration::from_millis;
    assert_eq!(between(ms(100)), ms(1000));
    assert_eq!(between(ms(2000)), ms(2000));
    assert_eq!(between(ms(10_000)), ms(10_000));
}

#[test]
fn keys_together_do_what_they_do_one_by_one() {
    let logs = Path::new("tests/fixtures/top");
    let end = keys::code(keys::Act::Last).unwrap();
    let menu = keys::code(keys::Act::Actions).unwrap();
    for all in [[end, b'K', b'K'], [end, b'k', b'J'], [end, menu, menu]] {
        let [one, together] = [true, false].map(|drawn| {
            let mut s = some();
            s.size = (120, 9);
            s.reconcile();
            for key in all {
                s.handle(key, logs);
                if drawn {
                    s.settle();
                }
            }
            s.settle();
            render(&s).0
        });
        assert_eq!(one, together, "{all:?}");
    }
}

#[test]
fn before_the_first_look_the_screen_says_so_and_keys_work() {
    let mut s = Snapshot::unread((80, 24));
    s.view.waiting = true;
    // So long that no beat of its own comes in between.
    s.view.delay = Delay::parse("9s").unwrap();
    let mut stage = Stage::of(s, None);
    stage.until("Reading...");
    assert!(!stage.screen().contains("unavailable"));
    stage.keys("?");
    stage.until("Aeon keys");
    stage.keys("?jj\x1bOR+");
    stage.until("- 9100ms +");
    assert!(stage.screen().contains("Reading..."));
    assert!(!stage.screen().contains("Freeze"), "no row, no menu");
    // The first look brings the processes, and their first beat is asked for.
    stage.beats.recv_timeout(LIMIT).unwrap();
    stage.news(Event::Beat(Beat::default()));
    stage.news(Event::Look(Ok(Box::new(some()))));
    stage.until(CLAUDE);
    stage.keys("+");
    stage.until("- 9200ms +");
    assert!(!stage.beats.try_recv().unwrap().is_empty());
    assert!(!stage.screen().contains("Reading..."));
    stage.news(Event::Look(Err(io::Error::other("no more"))));
    drop(stage.drawn);
    let (result, _) = stage.view.join().unwrap();
    assert!(result.is_err());
}

/// Whoever comes back to a pause that holds nothing and never ends is asked
/// about it by the first look, and by no later one.
#[test]
fn the_first_look_asks_about_a_pause_that_nothing_ends() {
    use crate::run::pause::{Hold, Selector};
    let paused = || {
        let mut s = some();
        s.pauses.all = Some(Hold {
            until: None,
            since: s.now.timestamp_millis() as u64 - 7_200_000,
        });
        s
    };
    let mut first = Snapshot::unread((100, 30));
    first.view.waiting = true;
    first.view.delay = Delay::parse("9s").unwrap();
    let mut stage = Stage::of(first, None);
    stage.until("Reading...");
    stage.news(Event::Look(Ok(Box::new(paused()))));
    stage.until("Keep holding new runs?");
    let screen = stage.screen();
    assert!(
        screen.contains("A pause without an end is on since 10:00 UTC and holds no run."),
        "{screen}"
    );
    assert!(screen.contains("> No"), "{screen}");
    // Escape leaves it on, the first line says so, and no look asks again.
    stage.keys("\x1b");
    stage.until("PAUSED until you resume");
    stage.news(Event::Look(Ok(Box::new(paused()))));
    stage.keys("+");
    stage.until("- 9100ms +");
    assert!(!stage.screen().contains("Keep holding new runs?"));
    assert!(stage.errands.try_recv().is_err());
    stage.end();
    // No is the first choice: Enter lifts it.
    let mut first = Snapshot::unread((100, 30));
    first.view.waiting = true;
    let mut stage = Stage::of(first, None);
    stage.news(Event::Look(Ok(Box::new(paused()))));
    stage.until("Keep holding new runs?");
    stage.keys("\r");
    let Errand::Pause(command) = stage.errand() else {
        panic!("no resume");
    };
    assert!(command.resume && command.selector == Selector::All);
    stage.end();
}

#[test]
fn a_reader_that_breaks_ends_the_view_and_its_end_is_waited_for() {
    let (send, events) = std::sync::mpsc::sync_channel(4);
    /// What a reader has open, and takes a moment to close.
    struct Last(Sender<()>);
    impl Drop for Last {
        fn drop(&mut self) {
            std::thread::sleep(Duration::from_millis(100));
            self.0.send(()).unwrap();
        }
    }
    for fail in [false, true] {
        let (over, ended) = channel();
        let reader = Reader::new("t", send.clone(), move || {
            let last = Last(over);
            move |fail: bool| {
                let _open = &last;
                assert!(!fail, "a fault on purpose");
                Event::End
            }
        });
        let reader = reader.unwrap();
        reader.ask(fail);
        let event = events.recv_timeout(LIMIT).unwrap();
        let faulted = matches!(event, Event::Look(Err(_)));
        assert_eq!(faulted, fail);
        drop(reader);
        ended.try_recv().expect("its end came before the drop's");
    }
}

#[test]
fn each_theme_becomes_the_terminals_own_colours_once() {
    use super::super::{board::Board, panels::Depth};
    // What is sent for the first frame, two themes on, and back again.
    let sent = |board: Option<Board>| {
        let mut s = some();
        s.view.board = board;
        let stage = Stage::of(s, None);
        let mut all = String::new();
        for (keys, shown) in [
            ("", ""),
            ("m\x1b[B", "e dark"),
            ("\x1b[B", "e light"),
            ("\x1b[A", "e dark"),
        ] {
            stage.keys(keys);
            for _ in 0..DRAWS {
                let text = stage.drawn.recv_timeout(LIMIT).unwrap();
                all.push_str(&text);
                if stage.view.is_finished() || text.contains(shown) || keys.is_empty() {
                    break;
                }
            }
        }
        stage.end();
        all
    };
    let all = sent(Some(Board::new(Depth::True)));
    let themes = [0, 1, 2, 1].map(|i| THEMES[i].base());
    let mut rest = all.as_str();
    for base in &themes {
        rest = rest.split_once(base.as_str()).expect("a theme's colours").1;
    }
    assert_eq!(all.matches("\x1b]11;").count(), themes.len());
    assert_eq!(
        themes[0],
        "\x1b]10;rgb:cc/cc/cc\x1b\\\x1b]11;rgb:0a/0a/0a\x1b\\"
    );
}

#[test]
fn only_panels_in_full_colour_touch_the_terminals_own_colours() {
    use super::super::{board::Board, panels::Depth};
    let boards = [Depth::None, Depth::Many].map(|d| Some(Board::new(d)));
    for board in boards.into_iter().chain([None]) {
        let mut s = some();
        s.view.board = board;
        let stage = Stage::of(s, None);
        let text = stage.drawn.recv_timeout(LIMIT).unwrap();
        assert!(!text.contains("\x1b]"), "{text:?}");
        stage.end();
    }
}

#[test]
fn f12_asks_the_next_look_once_and_does_not_wait_for_the_delay() {
    let with_rights = || {
        let mut s = some();
        s.admin = super::super::admin::tests::reading();
        s.view.delay = Delay::parse("10000ms").unwrap();
        s.reconcile();
        s
    };
    let mut stage = Stage::of(with_rights(), None);
    stage.until("ADMIN");
    assert_eq!(stage.looks.recv_timeout(LIMIT).unwrap().admin, None);
    stage.news(Event::Look(Ok(Box::new(with_rights()))));
    // Ten seconds until the next look; F12 has it asked for now.
    stage.keys("\x1b[24~");
    stage.until("Admin readings stopped");
    assert_eq!(stage.look().admin, Some(false));
    let mut off = with_rights();
    off.admin.on = false;
    stage.news(Event::Look(Ok(Box::new(off))));
    stage.when(|s| !s.contains("ADMIN"));
    // Asked once: nothing is left to ask, and no look hurries.
    assert!(stage.looks.try_recv().is_err());
    assert_eq!(stage.end().view.admin, None);
}

#[test]
fn f12_without_the_rights_has_the_system_asked_once_and_the_next_look_takes_the_answer() {
    use std::sync::atomic::Ordering;
    let normal = || {
        let mut s = some();
        s.admin.asks = true;
        s.view.delay = Delay::parse("10000ms").unwrap();
        s.reconcile();
        s
    };
    let mut stage = Stage::of(normal(), None);
    stage.until(CODEX);
    assert_eq!(stage.looks.recv_timeout(LIMIT).unwrap().admin, None);
    stage.news(Event::Look(Ok(Box::new(normal()))));
    assert_eq!(stage.asks.load(Ordering::Acquire), 0);
    // Ten seconds until the next look; F12 has the system asked now, and
    // the look that takes its answer asked for at once.
    stage.keys("\x1b[24~");
    assert_eq!(stage.look().admin, Some(true));
    assert_eq!(stage.asks.load(Ordering::Acquire), 1);
    // The terminal was sudo's meanwhile: every row is drawn again. Until
    // the look answers, the screen waits and does not say ADMIN.
    stage.until("Admin: waiting for the answer to the system's question");
    assert!(stage.screen().contains(CODEX), "{}", stage.screen());
    assert!(!stage.screen().contains("ADMIN"), "{}", stage.screen());
    // F12 again while it is open asks no second time.
    stage.keys("\x1b[24~");
    stage.until("still open");
    assert_eq!(stage.asks.load(Ordering::Acquire), 1);
    // The answer was yes: a helper reads.
    let mut on = normal();
    on.admin = super::super::admin::tests::reading();
    on.admin.held = false;
    stage.news(Event::Look(Ok(Box::new(on))));
    stage.until("ADMIN");
    // F12 ends the helper, with the next look and without a question.
    stage.keys("\x1b[24~");
    assert_eq!(stage.look().admin, Some(false));
    stage.until("Admin mode off: the helper ends");
    assert_eq!(stage.asks.load(Ordering::Acquire), 1);
    let s = stage.end();
    assert!(!s.view.ask);
    assert_eq!(s.view.admin, None);
}

#[test]
fn the_ledger_is_read_only_while_its_page_is_open() {
    for (page, screen) in [(None, CODEX), (Some(0), "Ledger  reading...")] {
        let mut s = some();
        s.view.page = page;
        let mut stage = Stage::of(s, None);
        stage.until(screen);
        let asked = stage.looks.recv_timeout(LIMIT).unwrap();
        assert_eq!(asked.ledger, page.is_some());
        stage.end();
    }
}
