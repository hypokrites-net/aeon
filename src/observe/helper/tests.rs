// SPDX-License-Identifier: BSD-3-Clause
//! Made-up records, a made-up helper and a made-up question. Nothing here
//! asks for rights, starts a process or opens a trace.
use super::*;
use crate::observe::admin::{Bytes, Mode};
use std::sync::{
    atomic::AtomicUsize,
    mpsc::{Sender, SyncSender, channel, sync_channel},
};

const EVERY: [Record; 11] = [
    Record::Hello {
        network: true,
        disk: false,
    },
    Record::Hello {
        network: false,
        disk: true,
    },
    Record::Start {
        pid: 4242,
        parent: 7,
    },
    Record::Start {
        pid: u32::MAX,
        parent: 0,
    },
    Record::Exit(4242),
    Record::Bytes(4242, Figure::Sent, 1),
    Record::Bytes(9, Figure::Received, u64::MAX),
    Record::Bytes(REST, Figure::Written, 5),
    Record::Lost,
    Record::Unknown(Figure::Read),
    Record::Beat,
];

fn all(records: &[Record]) -> Vec<u8> {
    records.iter().flat_map(|r| r.bytes()).collect()
}

fn records(bytes: &[u8]) -> Vec<Record> {
    let (each, rest) = bytes.as_chunks::<RECORD>();
    assert!(rest.is_empty(), "a part of a record");
    let read = |raw| Record::read(raw).expect("no record");
    each.iter().map(read).collect()
}

#[test]
fn every_record_is_sixteen_bytes_of_numbers_and_reads_back() {
    for record in EVERY {
        let raw = record.bytes();
        assert_eq!(raw.len(), 16);
        assert_eq!(Record::read(&raw), Some(record), "{record:?}");
    }
}

#[test]
fn what_is_not_on_the_list_is_no_record() {
    let none = |change: &dyn Fn(&mut [u8; RECORD]), of: Record| {
        let mut raw = of.bytes();
        change(&mut raw);
        assert_eq!(Record::read(&raw), None, "{raw:?} of {of:?}");
    };
    // A kind that is none, and nothing at all.
    for kind in [0, 8, 9, 0x41, 0xff] {
        none(&|raw| raw[0] = kind, Record::Beat);
    }
    assert_eq!(Record::read(&[0; RECORD]), None);
    assert_eq!(Record::read(b"{\"type\":\"file\"}\n"), None);
    for record in EVERY {
        // The two bytes that no kind uses.
        none(&|raw| raw[2] = 1, record);
        none(&|raw| raw[3] = 0x80, record);
    }
    // A first record with another word, with a process, with more flags.
    let hello = EVERY[0];
    none(&|raw| raw[15] ^= 1, hello);
    none(&|raw| raw[4] = 1, hello);
    none(&|raw| raw[1] = 4, hello);
    // A parent that is no process number; flags where there are none.
    let start = EVERY[2];
    none(&|raw| raw[12] = 1, start);
    none(&|raw| raw[1] = 1, start);
    // An end, a loss and a beat carry nothing.
    none(&|raw| raw[8] = 1, Record::Exit(4));
    none(&|raw| raw[1] = 1, Record::Exit(4));
    for empty in [Record::Lost, Record::Beat] {
        none(&|raw| raw[1] = 1, empty);
        none(&|raw| raw[4] = 1, empty);
        none(&|raw| raw[8] = 1, empty);
    }
    // A fifth figure.
    none(&|raw| raw[1] = 4, EVERY[5]);
    none(&|raw| raw[1] = 4, Record::Unknown(Figure::Sent));
    none(&|raw| raw[9] = 1, Record::Unknown(Figure::Sent));
}

/// What a made-up helper has read.
struct Read {
    reading: Reading,
    seen: SyncSender<Seen>,
}

fn reading(network: bool, disk: bool) -> Read {
    let (seen, events) = sync_channel(4096);
    let reading = Reading {
        events,
        lost: Arc::default(),
        counters: Arc::default(),
        network,
        disk,
    };
    Read { reading, seen }
}

#[test]
fn a_beat_writes_what_was_counted_once_and_what_was_lost() {
    let read = reading(true, true);
    let counters = &read.reading.counters;
    counters.add(7, Figure::Sent, 100);
    counters.add(7, Figure::Written, 3);
    counters.add(9, Figure::Received, 50);
    read.reading.lost.store(true, Ordering::Release);
    counters.unknown(Figure::Written);
    let (mut out, mut told) = (Vec::new(), [false; 2]);
    counted(&read.reading, &mut out, &mut told).unwrap();
    assert_eq!(
        records(&out),
        [
            Record::Lost,
            Record::Unknown(Figure::Read),
            Record::Bytes(7, Figure::Sent, 100),
            Record::Bytes(7, Figure::Written, 3),
            Record::Bytes(9, Figure::Received, 50),
            Record::Beat,
        ]
    );
    // The next beat: nothing new, and what is not read is not said twice.
    out.clear();
    counted(&read.reading, &mut out, &mut told).unwrap();
    assert_eq!(records(&out), [Record::Beat]);
    assert_eq!(told, [false, true]);
}

#[test]
fn a_beat_is_bounded_and_loses_no_byte_of_the_computer() {
    let read = reading(true, true);
    let more = MAX_PIDS as u32 + 100;
    for pid in 1..=more {
        read.reading.counters.add(pid, Figure::Written, 2);
        read.reading.counters.add(pid, Figure::Sent, 1);
    }
    let (mut out, mut told) = (Vec::new(), [false; 2]);
    counted(&read.reading, &mut out, &mut told).unwrap();
    let records = records(&out);
    // Two figures of each process that is counted apart, two of the rest,
    // and the beat.
    assert_eq!(records.len(), 2 * MAX_PIDS + 2 + 1);
    assert!(out.len() <= RECORD * (4 * MAX_PIDS + 4 + 4));
    let sum = |figure: Figure| -> u64 {
        let of = |r: &Record| match r {
            Record::Bytes(_, f, n) if *f == figure => *n,
            _ => 0,
        };
        records.iter().map(of).sum()
    };
    assert_eq!(sum(Figure::Written), 2 * u64::from(more));
    assert_eq!(sum(Figure::Sent), u64::from(more));
    assert!(records.contains(&Record::Bytes(REST, Figure::Written, 200)));
    assert!(records.contains(&Record::Bytes(REST, Figure::Sent, 100)));
}

/// What a made-up pipe was given, until it is closed.
struct Pipe {
    written: Arc<Mutex<Vec<u8>>>,
    closed: Arc<AtomicBool>,
}

impl Write for Pipe {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.closed.load(Ordering::Acquire) {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.written.lock().unwrap().extend(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn wait(what: &str, mut until: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !until() {
        assert!(Instant::now() < end, "{what}: not in time");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn the_helper_says_hello_writes_starts_and_ends_at_once_and_ends_with_its_pipe() {
    let read = reading(true, false);
    let written = Arc::<Mutex<Vec<u8>>>::default();
    let closed = Arc::new(AtomicBool::new(false));
    let mut pipe = Pipe {
        written: written.clone(),
        closed: closed.clone(),
    };
    let seen = read.seen.clone();
    // A long beat: what comes before it comes from the events alone.
    let long = Duration::from_secs(3600);
    let helper = thread::spawn(move || serve(&read.reading, &mut pipe, long));
    let got = || records(&written.lock().unwrap());
    let hello = Record::Hello {
        network: true,
        disk: false,
    };
    wait("hello", || got() == [hello]);
    seen.send(Seen::Start { pid: 5, parent: 4 }).unwrap();
    seen.send(Seen::Exit(5)).unwrap();
    let start = Record::Start { pid: 5, parent: 4 };
    wait("events", || got() == [hello, start, Record::Exit(5)]);
    // Aeon closed the pipe: the next write ends the helper.
    closed.store(true, Ordering::Release);
    seen.send(Seen::Exit(6)).unwrap();
    let why = helper.join().unwrap().unwrap_err();
    assert_eq!(why.kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(got().len(), 3);
}

#[test]
fn a_helper_with_nothing_to_tell_beats_and_so_finds_a_closed_pipe() {
    let read = reading(false, false);
    let written = Arc::<Mutex<Vec<u8>>>::default();
    let closed = Arc::new(AtomicBool::new(false));
    let mut pipe = Pipe {
        written: written.clone(),
        closed: closed.clone(),
    };
    let _seen = read.seen.clone();
    let beat = Duration::from_millis(5);
    let helper = thread::spawn(move || serve(&read.reading, &mut pipe, beat));
    let beats = || {
        let got = records(&written.lock().unwrap());
        got.iter().filter(|r| **r == Record::Beat).count()
    };
    wait("beats", || beats() >= 3);
    // No event comes; the beat alone meets the closed pipe.
    closed.store(true, Ordering::Release);
    let why = helper.join().unwrap().unwrap_err();
    assert_eq!(why.kind(), io::ErrorKind::BrokenPipe);
}

#[test]
fn many_events_at_once_are_all_written() {
    let read = reading(false, false);
    for pid in 0..(3 * BURST as u32 + 7) {
        read.seen.send(Seen::Exit(pid)).unwrap();
    }
    let written = Arc::<Mutex<Vec<u8>>>::default();
    let mut pipe = Pipe {
        written: written.clone(),
        closed: Arc::default(),
    };
    let Read { reading, seen } = read;
    let helper = thread::spawn(move || serve(&reading, &mut pipe, Duration::from_secs(3600)));
    let count = 3 * BURST + 7;
    wait("all of them", || {
        written.lock().unwrap().len() == RECORD * (1 + count)
    });
    // The events ended: so does the helper.
    drop(seen);
    assert!(helper.join().unwrap().is_err());
    let got = records(&written.lock().unwrap());
    let pids = got[1..].iter().map(|r| match r {
        Record::Exit(pid) => *pid,
        other => panic!("{other:?}"),
    });
    assert!(pids.eq(0..count as u32));
}

/// A made-up line: the bytes, then its end; and what was dropped when.
struct Wire {
    bytes: io::Cursor<Vec<u8>>,
    order: Sender<&'static str>,
}

impl io::Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.bytes.read(buf)
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        let _ = self.order.send("pipe");
    }
}

struct Waiter(Sender<&'static str>);

impl Drop for Waiter {
    fn drop(&mut self) {
        let _ = self.0.send("helper");
    }
}

fn line(bytes: Vec<u8>, network: bool, disk: bool) -> (Line, Receiver<&'static str>) {
    let (order, dropped) = channel();
    let wire = Wire {
        bytes: io::Cursor::new(bytes),
        order: order.clone(),
    };
    let line = Line {
        read: Box::new(wire),
        network,
        disk,
        guard: Some(Box::new(Waiter(order))),
    };
    (line, dropped)
}

/// A start is what this Aeon read of the process: here, that it is gone.
fn gone(pid: u32, parent: u32) -> Event {
    Event::Connect {
        pid,
        remote: format!("started by {parent}"),
    }
}

fn events(feed: &Feed) -> Vec<Event> {
    let mut all = Vec::new();
    loop {
        match feed.events.recv_timeout(Duration::from_secs(20)) {
            Ok(event) => all.push(event),
            Err(RecvTimeoutError::Disconnected) => return all,
            Err(RecvTimeoutError::Timeout) => panic!("the feed did not end"),
        }
    }
}

#[test]
fn the_records_become_events_and_counted_bytes() {
    let bytes = all(&[
        Record::Start { pid: 5, parent: 4 },
        Record::Bytes(5, Figure::Sent, 10),
        Record::Bytes(5, Figure::Sent, 5),
        Record::Bytes(6, Figure::Read, 7),
        Record::Beat,
        Record::Exit(5),
        Record::Lost,
        Record::Unknown(Figure::Written),
    ]);
    let (line, dropped) = line(bytes, true, true);
    let feed = feed(line, gone).unwrap();
    assert_eq!(feed.name, "admin helper");
    assert_eq!(
        events(&feed),
        [
            Event::Connect {
                pid: 5,
                remote: "started by 4".into()
            },
            Event::Exit(5)
        ]
    );
    assert!(feed.lost.load(Ordering::Acquire));
    let reads = feed.reads.as_ref().unwrap();
    assert!(reads.network && reads.disk);
    assert_eq!(reads.counters.known(), [true, false]);
    let (sum, by_pid) = reads.counters.take();
    let five = Bytes {
        sent: 15,
        ..Bytes::default()
    };
    assert_eq!(by_pid[&5], five);
    assert_eq!((sum.sent, sum.read), (15, 7));
    // At its end the pipe is closed first, then the helper is waited for.
    let order: Vec<_> = dropped.iter().collect();
    assert_eq!(order, ["pipe", "helper"]);
}

#[test]
fn a_record_that_is_none_ends_the_feed_and_nothing_after_it_counts() {
    let mut second = Record::Exit(8).bytes();
    second[2] = 1;
    for bad in [
        second.to_vec(),
        b"sudo: a password".to_vec(),
        // A second first record.
        EVERY[0].bytes().to_vec(),
        // A part of a record, and then the end.
        vec![3, 0, 0],
    ] {
        let mut bytes = all(&[Record::Exit(1)]);
        bytes.extend(&bad);
        bytes.extend(all(&[Record::Exit(2), Record::Bytes(2, Figure::Sent, 9)]));
        let (line, _dropped) = line(bytes, true, true);
        let feed = feed(line, gone).unwrap();
        // A part of a record takes the bytes after it for its own, and
        // that is no record either.
        assert_eq!(events(&feed), [Event::Exit(1)], "{bad:?}");
        let (sum, _) = feed.reads.as_ref().unwrap().counters.take();
        assert_eq!(sum.sent, 0, "{bad:?}");
    }
}

/// A line that beats for ever, as a helper with nothing to tell.
struct Beating(Arc<AtomicBool>);

impl io::Read for Beating {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        thread::sleep(Duration::from_millis(2));
        let raw = Record::Beat.bytes();
        let n = buf.len().min(RECORD);
        buf[..n].copy_from_slice(&raw[..n]);
        Ok(n)
    }
}

impl Drop for Beating {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[test]
fn a_feed_that_is_dropped_closes_the_pipe() {
    let closed = Arc::new(AtomicBool::new(false));
    let line = Line {
        read: Box::new(Beating(closed.clone())),
        network: false,
        disk: false,
        guard: None,
    };
    let feed = feed(line, gone).unwrap();
    thread::sleep(Duration::from_millis(20));
    assert!(!closed.load(Ordering::Acquire));
    // F12, or the end of Aeon: within a beat the reading end is closed,
    // and that ends the helper.
    drop(feed);
    wait("the pipe", || closed.load(Ordering::Acquire));
}

#[test]
fn the_first_record_must_be_the_helpers() {
    let first = Record::Hello {
        network: false,
        disk: true,
    };
    assert_eq!(hello(&mut &first.bytes()[..]).unwrap(), (false, true));
    for not in [
        Record::Beat.bytes().to_vec(),
        b"[sudo] password".to_vec(),
        b"0123456789abcdef".to_vec(),
        Vec::new(),
    ] {
        assert!(hello(&mut &not[..]).is_err(), "{not:?}");
    }
}

#[test]
fn each_way_a_helper_ends_early_has_its_sentence() {
    let all = [
        code::NO_RIGHTS,
        code::ANOTHER,
        code::NO_ASKER,
        code::NO_SESSION,
        code::WRONG_CLIENT,
        code::NO_PIPE,
    ];
    let said: Vec<_> = all.map(|c| ended(Some(c.into()))).into();
    for (at, one) in said.iter().enumerate() {
        assert!(!one.contains("code"), "{one}");
        assert!(!said[..at].contains(one), "{one}");
    }
    assert!(ended(Some(code::ANOTHER.into())).starts_with("another Aeon has admin mode"));
    assert_eq!(
        ended(Some(77)),
        "the helper ended before it read anything (code 77)"
    );
    assert_eq!(ended(None), "the helper ended before it read anything");
}

/// A made-up question. `answers` are taken one for each time it is put;
/// where there is none left it waits for `later`.
struct Asks {
    terminal: bool,
    refuses: Option<String>,
    put: Arc<AtomicUsize>,
    answers: Mutex<Vec<io::Result<Line>>>,
    later: Mutex<Receiver<io::Result<Line>>>,
}

impl Prompt for Asks {
    fn refuses(&self) -> Option<String> {
        self.refuses.clone()
    }
    fn on_terminal(&self) -> bool {
        self.terminal
    }
    fn ask(&self) -> io::Result<Line> {
        self.put.fetch_add(1, Ordering::AcqRel);
        if let Some(answer) = self.answers.lock().unwrap().pop() {
            return answer;
        }
        let later = self.later.lock().unwrap();
        later.recv().unwrap_or(Err(io::ErrorKind::TimedOut.into()))
    }
}

struct Asked {
    asker: Arc<Asker>,
    put: Arc<AtomicUsize>,
    answer: Sender<io::Result<Line>>,
}

fn asker(terminal: bool, refuses: Option<&str>, answers: Vec<io::Result<Line>>) -> Asked {
    let (answer, later) = channel();
    let put = Arc::<AtomicUsize>::default();
    let asks = Asks {
        terminal,
        refuses: refuses.map(Into::into),
        put: put.clone(),
        answers: Mutex::new(answers),
        later: Mutex::new(later),
    };
    Asked {
        asker: Asker::new(Box::new(asks)),
        put,
        answer,
    }
}

/// A helper that beats until its line is dropped, and says when it was.
fn helper(network: bool) -> (Line, Arc<AtomicBool>) {
    let closed = Arc::new(AtomicBool::new(false));
    let line = Line {
        read: Box::new(Beating(closed.clone())),
        network,
        disk: network,
        guard: None,
    };
    (line, closed)
}

const AT: fn(u64) -> Duration = Duration::from_secs;
const SCANNING: &str = "Events off (needs admin): scanning every 2s";

#[test]
fn nothing_is_asked_at_the_start_and_nothing_by_a_look() {
    let asked = asker(false, None, Vec::new());
    let source = Box::new(Helper(asked.asker.clone()));
    let (mut mode, mut collector) = Mode::start(source, "admin");
    assert_eq!(collector.status(), SCANNING);
    let shown = mode.look(None, &mut collector, AT(1), None);
    assert!(!shown.held && !shown.on && !shown.asking);
    assert_eq!((shown.cannot, shown.failed), (None, None));
    // The system may be asked: that is all a look says of it.
    assert!(shown.asks);
    // A look that asks for the readings, when no key had the system
    // asked: the question is not put from there.
    let shown = mode.look(Some(true), &mut collector, AT(2), None);
    assert!(!shown.on && !shown.asking);
    assert_eq!(shown.failed.as_deref(), Some("permission denied"));
    assert_eq!(collector.status(), SCANNING);
    assert_eq!(asked.put.load(Ordering::Acquire), 0);
}

#[test]
fn the_question_is_put_once_and_its_answer_turns_the_mode_on() {
    let asked = asker(false, None, Vec::new());
    let source = Box::new(Helper(asked.asker.clone()));
    let (mut mode, mut collector) = Mode::start(source, "admin");
    // F12: a thread of its own waits for the answer.
    asked.asker.ask();
    wait("the question", || asked.put.load(Ordering::Acquire) == 1);
    let shown = mode.look(Some(true), &mut collector, AT(1), None);
    assert!(shown.asking && !shown.on && shown.failed.is_none());
    assert_eq!(collector.status(), SCANNING);
    // While it is open: no second question, and a look changes nothing.
    asked.asker.ask();
    let shown = mode.look(Some(true), &mut collector, AT(2), None);
    assert!(shown.asking && !shown.on);
    let shown = mode.look(Some(false), &mut collector, AT(3), None);
    assert!(shown.asking && !shown.on);
    // A second question would be put from a thread of its own.
    thread::sleep(Duration::from_millis(100));
    assert_eq!(asked.put.load(Ordering::Acquire), 1);
    // Yes: the helper's line comes, and the next look has the mode on.
    let (line, closed) = helper(true);
    asked.answer.send(Ok(line)).unwrap();
    let mut at = 4;
    let shown = loop {
        let shown = mode.look(None, &mut collector, AT(at), None);
        if !shown.asking {
            break shown;
        }
        assert!(at < 2000, "no answer");
        thread::sleep(Duration::from_millis(5));
        at += 1;
    };
    assert!(shown.on && !shown.held && shown.network && shown.disk);
    assert_eq!(collector.status(), "Events on (admin helper)");
    assert!(!closed.load(Ordering::Acquire));
    // F12 again: all as before the mode, and the helper's pipe is closed.
    let shown = mode.look(Some(false), &mut collector, AT(at + 1), None);
    assert!(!shown.on && !shown.asking && shown.failed.is_none());
    assert_eq!(collector.status(), SCANNING);
    wait("the pipe", || closed.load(Ordering::Acquire));
    // Nothing of it is kept: the next F12 asks again.
    asked.asker.ask();
    wait("the second question", || {
        asked.put.load(Ordering::Acquire) == 2
    });
}

#[test]
fn a_refusal_leaves_all_as_it_was_and_says_why() {
    let no = refusal("the system's question was answered with no");
    let (line, _closed) = helper(false);
    // Taken from the end: first no, then yes.
    let asked = asker(true, None, vec![Ok(line), Err(no)]);
    let source = Box::new(Helper(asked.asker.clone()));
    let (mut mode, mut collector) = Mode::start(source, "admin");
    // On the terminal the answer is there when `ask` returns.
    asked.asker.ask();
    let shown = mode.look(Some(true), &mut collector, AT(1), None);
    assert!(!shown.on && !shown.asking);
    assert_eq!(
        shown.failed.as_deref(),
        Some("the system's question was answered with no")
    );
    assert_eq!(collector.status(), SCANNING);
    assert_eq!(asked.put.load(Ordering::Acquire), 1);
    // The line stays until the next F12, which asks again.
    let shown = mode.look(None, &mut collector, AT(2), None);
    assert!(shown.failed.is_some());
    asked.asker.ask();
    let shown = mode.look(Some(true), &mut collector, AT(3), None);
    assert!(shown.on && shown.failed.is_none());
    // A helper that counts no bytes: events at once, and the view says so.
    assert!(!shown.network && !shown.disk);
    assert_eq!(asked.put.load(Ordering::Acquire), 2);
}

#[test]
fn where_it_cannot_be_asked_the_look_says_why_and_no_question_is_put() {
    let why = "Admin mode asks only for an Aeon that nobody else can change";
    let asked = asker(false, Some(why), Vec::new());
    let source = Box::new(Helper(asked.asker.clone()));
    let (mut mode, mut collector) = Mode::start(source, "admin");
    let shown = mode.look(None, &mut collector, AT(1), None);
    assert_eq!(shown.cannot.as_deref(), Some(why));
    assert!(!shown.on && !shown.asking && !shown.asks);
    assert_eq!(asked.put.load(Ordering::Acquire), 0);
}

#[test]
fn a_question_that_could_not_be_put_says_so_in_place_of_an_answer() {
    let asked = asker(true, None, Vec::new());
    let source = Box::new(Helper(asked.asker.clone()));
    let (mut mode, mut collector) = Mode::start(source, "admin");
    asked
        .asker
        .fail("the terminal's keys could not be left to sudo");
    let shown = mode.look(Some(true), &mut collector, AT(1), None);
    assert!(!shown.on && !shown.asking);
    assert_eq!(
        shown.failed.as_deref(),
        Some("the terminal's keys could not be left to sudo")
    );
    assert_eq!(asked.put.load(Ordering::Acquire), 0);
}

#[test]
fn a_helper_that_ends_takes_the_mode_with_it() {
    // Its line ends after one record: killed, or its events ended.
    let (line, _dropped) = line(all(&[Record::Beat]), true, true);
    let asked = asker(true, None, vec![Ok(line)]);
    let source = Box::new(Helper(asked.asker.clone()));
    let (mut mode, mut collector) = Mode::start(source, "admin");
    asked.asker.ask();
    assert!(mode.look(Some(true), &mut collector, AT(1), None).on);
    wait("the end", || {
        collector.tick(None);
        !collector.listening()
    });
    let shown = mode.look(None, &mut collector, AT(2), None);
    assert!(!shown.on && !shown.asking);
    assert_eq!(
        collector.status(),
        "Events off (admin helper ended): scanning every 2s"
    );
}

#[test]
fn an_aeon_with_the_rights_asks_for_no_helper() {
    let started = AtomicUsize::new(0);
    let start = |_: &std::path::Path| {
        started.fetch_add(1, Ordering::AcqRel);
        Err(io::ErrorKind::TimedOut.into())
    };
    let closed = || Ok(std::path::PathBuf::from("aeon"));
    {
        // It starts no program at all, this one neither.
        let _rights = crate::rights::testing::pretend(true, false);
        let why = put(closed, start).err().unwrap();
        assert_eq!(why.to_string(), crate::rights::NOT_STARTED);
        assert_eq!(started.load(Ordering::Acquire), 0);
        // And it reads for itself.
        assert!(source().held());
    }
    let _normal = crate::rights::testing::pretend(false, false);
    assert_eq!(
        put(closed, start).err().unwrap().kind(),
        io::ErrorKind::TimedOut
    );
    assert_eq!(started.load(Ordering::Acquire), 1);
    // A normal Aeon has the helper for a source, and nothing is asked by
    // taking it or by opening it.
    let mut source = source();
    assert!(!source.held());
    let why = source.open().err().unwrap();
    assert_eq!(why.kind(), io::ErrorKind::PermissionDenied);
    assert!(source.answer().is_none());
}

#[test]
fn the_check_stands_before_the_question_and_what_was_checked_is_started() {
    let _normal = crate::rights::testing::pretend(false, false);
    let started = Mutex::new(Vec::new());
    let start = |program: &std::path::Path| {
        started.lock().unwrap().push(program.to_owned());
        Err(io::ErrorKind::TimedOut.into())
    };
    // Installed where the account can write: no question, whoever asks.
    let open = || Err("the folder it is in can be changed".to_owned());
    let why = put(open, start).err().unwrap();
    assert_eq!(why.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(why.to_string(), "the folder it is in can be changed");
    assert!(started.lock().unwrap().is_empty());
    // Closed: the question is put for the very file that was checked.
    let file = std::path::Path::new("closed").join("aeon");
    let closed = || Ok(file.clone());
    assert!(put(closed, start).is_err());
    assert_eq!(*started.lock().unwrap(), std::slice::from_ref(&file));
    // Where the tests run, this program is in a folder of the account:
    // the system's own check says why not, and so no question is put.
    assert!(System.refuses().is_some());
    assert!(checked().is_err());
}

#[test]
fn an_answer_that_nobody_waits_for_is_dropped_with_its_helper() {
    let (first, first_closed) = helper(true);
    let (second, second_closed) = helper(true);
    // Taken from the end.
    let asked = asker(true, None, vec![Ok(second), Ok(first)]);
    let source = Box::new(Helper(asked.asker.clone()));
    let (mut mode, mut collector) = Mode::start(source, "admin");
    asked.asker.ask();
    assert!(mode.look(Some(true), &mut collector, AT(1), None).on);
    // A second question was put and answered while the mode is on.
    asked.asker.ask();
    let shown = mode.look(Some(true), &mut collector, AT(2), None);
    assert!(shown.on && !shown.asking);
    // Its helper is ended; the one that reads goes on.
    wait("the second pipe", || second_closed.load(Ordering::Acquire));
    assert!(!first_closed.load(Ordering::Acquire));
    // Nothing of it is left for a later F12: off, and then a new question.
    assert!(!mode.look(Some(false), &mut collector, AT(3), None).on);
    wait("the first pipe", || first_closed.load(Ordering::Acquire));
    let shown = mode.look(Some(true), &mut collector, AT(4), None);
    assert!(!shown.on && !shown.asking);
    assert_eq!(shown.failed.as_deref(), Some("permission denied"));
    assert_eq!(asked.put.load(Ordering::Acquire), 2);
}

#[test]
fn the_command_is_one_word_that_no_command_line_of_a_user_has() {
    assert_eq!(COMMAND, "--internal-admin-helper");
    assert!(!COMMAND.contains(char::is_whitespace));
}

#[cfg(windows)]
#[test]
fn without_the_rights_the_helper_ends_at_once_and_makes_nothing() {
    if crate::run::deep::elevated() {
        return;
    }
    assert_eq!(windows::run(), code::NO_RIGHTS);
}
