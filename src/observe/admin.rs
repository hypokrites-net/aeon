// SPDX-License-Identifier: BSD-3-Clause
//! Admin mode: what the rights of the system add to the live view, and the
//! one interface between the view and whatever reads it
//! (docs/proposals/admin-mode.md). The view sees a [`Source`] and the
//! [`Feed`] it opens: this process when it was started with the rights, the
//! helper that asks for them later. The list of figures is fixed: bytes
//! sent, received, read from a disk and written to one, by process. No
//! command, path or filter goes the other way.
use super::{Collector, Feed};
use std::{
    collections::BTreeMap,
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Processes whose bytes are counted apart between two readings, and whose
/// sums are kept. What more there is counts for the computer only.
pub const MAX_PIDS: usize = 4096;

/// What F12 leaves in the status line when it stopped the readings.
pub const STOPPED: &str = "stopped with F12, the rights stay";

/// Which bytes an event counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Figure {
    Sent,
    Received,
    Read,
    Written,
}

/// Bytes sent and received over the network, read from a disk and written
/// to one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bytes {
    pub sent: u64,
    pub received: u64,
    pub read: u64,
    pub written: u64,
}

impl Bytes {
    fn count(&mut self, figure: Figure, bytes: u64) {
        let sum = match figure {
            Figure::Sent => &mut self.sent,
            Figure::Received => &mut self.received,
            Figure::Read => &mut self.read,
            Figure::Written => &mut self.written,
        };
        *sum = sum.saturating_add(bytes);
    }

    fn add(&mut self, more: &Bytes) {
        self.count(Figure::Sent, more.sent);
        self.count(Figure::Received, more.received);
        self.count(Figure::Read, more.read);
        self.count(Figure::Written, more.written);
    }
}

#[derive(Default)]
struct Counted {
    all: Bytes,
    by_pid: BTreeMap<u32, Bytes>,
}

/// Counted where the events arrive, taken by the look. Never more than
/// [`MAX_PIDS`] processes between two looks.
#[derive(Default)]
pub struct Counters {
    counted: Mutex<Counted>,
    /// Events of the network, and of the disks, came in a layout nobody
    /// checked: that figure is not shown any more.
    unknown: [AtomicBool; 2],
}

impl Counters {
    pub fn add(&self, pid: u32, figure: Figure, bytes: u64) {
        let Ok(mut counted) = self.counted.lock() else {
            return;
        };
        counted.all.count(figure, bytes);
        if counted.by_pid.len() < MAX_PIDS || counted.by_pid.contains_key(&pid) {
            counted.by_pid.entry(pid).or_default().count(figure, bytes);
        }
    }

    /// What was counted since the last call: of all, and by process.
    pub fn take(&self) -> (Bytes, BTreeMap<u32, Bytes>) {
        let counted = self.counted.lock().map(|mut c| std::mem::take(&mut *c));
        let counted = counted.unwrap_or_default();
        (counted.all, counted.by_pid)
    }

    /// An event of this figure could not be read: a zero would be wrong.
    pub fn unknown(&self, figure: Figure) {
        let disk = matches!(figure, Figure::Read | Figure::Written);
        self.unknown[usize::from(disk)].store(true, Ordering::Release);
    }

    /// Whether the network's bytes, and the disks', can be believed.
    pub(super) fn known(&self) -> [bool; 2] {
        [0, 1].map(|i| !self.unknown[i].load(Ordering::Acquire))
    }
}

/// The figures a feed counts beside its events, and which of them it has.
pub struct Reads {
    pub counters: Arc<Counters>,
    pub network: bool,
    pub disk: bool,
}

/// Whatever gives the readings that need the rights.
pub trait Source: Send {
    /// They can be had without a question.
    fn held(&self) -> bool;
    /// Start them. The error says why there are none; `WouldBlock` that
    /// the user was asked and has not answered yet.
    fn open(&mut self) -> io::Result<Feed>;
    /// What came of a question that [`Source::open`] left open; None
    /// while there is no answer.
    fn answer(&mut self) -> Option<io::Result<Feed>> {
        None
    }
    /// Whether the user can be asked for the readings: None for a source
    /// that never asks, else yes, or why not on this computer.
    fn question(&mut self) -> Option<Result<(), String>> {
        None
    }
}

/// This process itself: it has the rights, or it has no such readings.
pub struct Own;

impl Source for Own {
    fn held(&self) -> bool {
        crate::rights::held()
    }

    fn open(&mut self) -> io::Result<Feed> {
        super::open()
    }
}

/// What the view shows of the mode.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shown {
    /// This Aeon has the rights of the system.
    pub held: bool,
    /// The readings that need them are taken.
    pub on: bool,
    /// Why readings that were asked for did not start.
    pub failed: Option<String>,
    /// F12 asked for them, and no look has answered yet.
    pub starting: bool,
    /// The system asks the user for the rights, and has no answer yet.
    pub asking: bool,
    /// Without the rights: F12 may have the system ask for them. Where
    /// nothing says so, nothing is asked.
    pub asks: bool,
    /// Why they are not asked for on this computer.
    pub cannot: Option<String>,
    /// The reader counts the bytes of the network, and those of the disks.
    pub network: bool,
    pub disk: bool,
    /// Seconds between the last two readings; 0 before the second one.
    pub secs: f64,
    /// Counted between them: of all processes, and by process.
    pub all: Bytes,
    pub now: BTreeMap<u32, Bytes>,
    /// Counted since the readings began, by process.
    pub sums: BTreeMap<u32, Bytes>,
}

impl Shown {
    /// What these processes moved between the last two readings, and since
    /// the readings began. None while nothing is read.
    pub fn of(&self, pids: impl IntoIterator<Item = u32>) -> Option<(Bytes, Bytes)> {
        if !self.on || !(self.network || self.disk) {
            return None;
        }
        let (mut now, mut sum) = (Bytes::default(), Bytes::default());
        for pid in pids {
            if let Some(bytes) = self.now.get(&pid) {
                now.add(bytes);
            }
            if let Some(bytes) = self.sums.get(&pid) {
                sum.add(bytes);
            }
        }
        Some((now, sum))
    }

    /// Bytes a second; None before the second reading.
    pub fn rate(&self, bytes: u64) -> Option<f64> {
        (self.secs > 0.).then(|| bytes as f64 / self.secs)
    }
}

/// The mode itself: on or off, and what was counted. Nothing of it is kept
/// beyond the process.
pub struct Mode {
    source: Box<dyn Source>,
    /// What the events' line names as missing without the mode.
    needs: &'static str,
    held: bool,
    on: bool,
    asking: bool,
    asks: bool,
    cannot: Option<String>,
    failed: Option<String>,
    /// When the counters were last taken.
    last: Option<Duration>,
    sums: BTreeMap<u32, Bytes>,
}

impl Mode {
    /// As Aeon starts: the events are opened as they always were, and with
    /// the rights the mode is on without a question.
    pub fn start(mut source: Box<dyn Source>, needs: &'static str) -> (Self, Collector) {
        let held = source.held();
        let feed = source.open();
        let failed = match &feed {
            Err(e) if held => Some(e.to_string()),
            _ => None,
        };
        let question = match held {
            true => None,
            false => source.question(),
        };
        let asks = matches!(question, Some(Ok(())));
        let cannot = question.and_then(Result::err);
        let mode = Self {
            source,
            needs,
            held,
            on: held && feed.is_ok(),
            asking: false,
            asks,
            cannot,
            failed,
            last: None,
            sums: BTreeMap::new(),
        };
        let mut collector = Collector::new(feed, needs);
        // With the rights it is not they that are missing.
        if let Some(why) = &mode.failed {
            collector.close(why.clone());
        }
        (mode, collector)
    }

    /// What a look does: first what F12 asked, then the reading.
    pub fn look(
        &mut self,
        asked: Option<bool>,
        collector: &mut Collector,
        at: Duration,
        alive: Option<&dyn Fn(u32) -> bool>,
    ) -> Shown {
        if let Some(on) = asked {
            self.set(on, collector);
        }
        // An answer that nobody waits for is dropped, and with it the line
        // of its helper: none reads where the screen does not say so.
        if (self.asking || self.on)
            && let Some(answer) = self.source.answer()
            && self.asking
        {
            self.take(answer, collector);
        }
        self.read(collector, at, alive)
    }

    /// F12, as the view asked: start the readings, or stop them. Stopping
    /// ends the event session, and with it a helper; the rights of this
    /// process stay as they are.
    pub fn set(&mut self, on: bool, collector: &mut Collector) {
        if on == self.on || self.asking {
            return;
        }
        self.failed = None;
        self.last = None;
        self.sums.clear();
        if !on {
            // Without rights of its own all is as before the mode.
            collector.close(match self.held {
                true => STOPPED.into(),
                false => format!("needs {}", self.needs),
            });
            self.on = false;
            return;
        }
        match self.source.open() {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.asking = true,
            answer => self.take(answer, collector),
        }
    }

    /// What came of a start: the readings, or one line on why there are
    /// none, with all else as it was.
    fn take(&mut self, answer: io::Result<Feed>, collector: &mut Collector) {
        self.asking = false;
        match answer {
            Ok(feed) => {
                collector.resume(feed);
                self.on = true;
            }
            Err(e) => self.failed = Some(e.to_string()),
        }
    }

    /// Take what the feed counted. `at` is a clock that never goes back;
    /// `alive` says which processes are still there, where that is known.
    pub fn read(
        &mut self,
        collector: &Collector,
        at: Duration,
        alive: Option<&dyn Fn(u32) -> bool>,
    ) -> Shown {
        if self.on && !collector.listening() {
            // It ended by itself: the status line says so, and F12 starts it.
            self.on = false;
        }
        let mut shown = Shown {
            held: self.held,
            on: self.on,
            failed: self.failed.clone(),
            asking: self.asking,
            asks: self.asks,
            cannot: self.cannot.clone(),
            ..Shown::default()
        };
        let Some(reads) = collector.reads().filter(|_| self.on) else {
            self.last = None;
            self.sums.clear();
            return shown;
        };
        let [network, disk] = reads.counters.known();
        (shown.network, shown.disk) = (reads.network && network, reads.disk && disk);
        let (all, now) = reads.counters.take();
        let before = self.last.replace(at);
        // Those that left first: what is new may be younger than `alive`.
        if let Some(alive) = alive {
            self.sums.retain(|pid, _| alive(*pid));
        }
        for (pid, bytes) in &now {
            if self.sums.len() < MAX_PIDS || self.sums.contains_key(pid) {
                self.sums.entry(*pid).or_default().add(bytes);
            }
        }
        // What was counted before the first reading has no span to stand in.
        if let Some(secs) = before.and_then(|then| at.checked_sub(then)) {
            shown.secs = secs.as_secs_f64();
            shown.all = all;
            shown.now = now;
        }
        shown.sums = self.sums.clone();
        shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    };

    /// A made-up reader: which rights it has, and how often it was opened.
    struct Fake {
        held: bool,
        refuses: Arc<AtomicBool>,
        opened: Arc<AtomicUsize>,
        counters: Arc<Counters>,
        /// Dropped with the feed, as an event session is stopped.
        open: Arc<AtomicBool>,
    }

    struct Session(Arc<AtomicBool>);
    impl Drop for Session {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }

    impl Source for Fake {
        fn held(&self) -> bool {
            self.held
        }
        fn open(&mut self) -> io::Result<Feed> {
            if !self.held {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            if self.refuses.load(Ordering::Acquire) {
                return Err(io::Error::other("no session"));
            }
            self.opened.fetch_add(1, Ordering::AcqRel);
            self.open.store(true, Ordering::Release);
            let (_, events) = mpsc::sync_channel(1);
            Ok(Feed {
                name: "made up",
                events,
                lost: Arc::default(),
                guard: Some(Box::new(Session(self.open.clone()))),
                reads: Some(Reads {
                    counters: self.counters.clone(),
                    network: true,
                    disk: true,
                }),
            })
        }
    }

    type Parts = (
        Arc<Counters>,
        Arc<AtomicBool>,
        Arc<AtomicUsize>,
        Arc<AtomicBool>,
    );

    fn fake(held: bool) -> (Box<dyn Source>, Parts) {
        let fake = Fake {
            held,
            refuses: Arc::default(),
            opened: Arc::default(),
            counters: Arc::default(),
            open: Arc::default(),
        };
        let parts = (
            fake.counters.clone(),
            fake.open.clone(),
            fake.opened.clone(),
            fake.refuses.clone(),
        );
        (Box::new(fake), parts)
    }

    const AT: fn(u64) -> Duration = Duration::from_secs;

    #[test]
    fn started_with_the_rights_the_mode_is_on_and_counts_by_process() {
        let (source, (counters, open, ..)) = fake(true);
        let (mut mode, collector) = Mode::start(source, "admin");
        assert!(open.load(Ordering::Acquire));
        assert_eq!(collector.status(), "Events on (made up)");
        // Before the first reading: counted, but over no span.
        counters.add(7, Figure::Sent, 1);
        let first = mode.read(&collector, AT(10), None);
        assert!(first.held && first.on && first.network && first.disk);
        assert_eq!((first.secs, first.all), (0., Bytes::default()));
        assert_eq!(first.rate(100), None);
        assert_eq!(first.sums[&7].sent, 1);

        counters.add(7, Figure::Sent, 1000);
        counters.add(7, Figure::Received, 4000);
        counters.add(8, Figure::Written, 600);
        counters.add(9, Figure::Read, 50);
        let shown = mode.read(&collector, AT(12), None);
        assert_eq!(shown.secs, 2.);
        assert_eq!(shown.rate(1000), Some(500.));
        let all = Bytes {
            sent: 1000,
            received: 4000,
            read: 50,
            written: 600,
        };
        assert_eq!(shown.all, all);
        // A task is its processes together; 9 is somebody else's.
        let (now, sum) = shown.of([7, 8, 1234]).unwrap();
        let mine = Bytes { read: 0, ..all };
        assert_eq!(now, mine);
        assert_eq!(sum, Bytes { sent: 1001, ..mine });
        // The next span starts at nothing; the sums stay.
        let next = mode.read(&collector, AT(13), None);
        assert_eq!(next.all, Bytes::default());
        assert_eq!(next.of([7]).unwrap().1.received, 4000);
        // A process that left takes its sum with it. One that the list of
        // the processes does not know yet keeps what it just moved.
        counters.add(50, Figure::Sent, 5);
        let last = mode.read(&collector, AT(14), Some(&|pid| pid == 8));
        assert_eq!(last.of([7]).unwrap().1, Bytes::default());
        assert_eq!(last.of([8]).unwrap().1.written, 600);
        assert_eq!(last.of([50]).unwrap().1.sent, 5);
        // An event in a layout nobody checked: that figure is not shown.
        counters.unknown(Figure::Written);
        let shown = mode.read(&collector, AT(15), None);
        assert!(shown.network && !shown.disk);
        counters.unknown(Figure::Sent);
        let shown = mode.read(&collector, AT(16), None);
        assert!(shown.on && !shown.network && !shown.disk);
        assert_eq!(shown.of([8]), None);
    }

    #[test]
    fn f12_stops_the_readings_and_starts_them_again() {
        let (source, (counters, open, opened, refuses)) = fake(true);
        let (mut mode, mut collector) = Mode::start(source, "admin");
        counters.add(7, Figure::Sent, 9);
        mode.read(&collector, AT(1), None);

        let off = mode.look(Some(false), &mut collector, AT(2), None);
        assert!(off.held && !off.on);
        // The session is ended, not only left unread.
        assert!(!open.load(Ordering::Acquire));
        assert_eq!(
            collector.status(),
            "Events off (stopped with F12, the rights stay): scanning every 2s"
        );
        counters.add(7, Figure::Sent, 9);
        // A look that was asked nothing leaves it off.
        let off = mode.look(None, &mut collector, AT(2), None);
        assert!(off.held && !off.on);
        assert_eq!(off.of([7]), None);
        assert!(off.sums.is_empty());
        // Off twice is off once.
        mode.set(false, &mut collector);
        assert_eq!(opened.load(Ordering::Acquire), 1);

        // What was counted while it was off is not shown as a rate.
        let on = mode.look(Some(true), &mut collector, AT(3), None);
        assert_eq!(opened.load(Ordering::Acquire), 2);
        assert!(open.load(Ordering::Acquire));
        assert_eq!(collector.status(), "Events on (made up)");
        assert!(on.on);
        assert_eq!((on.secs, on.all), (0., Bytes::default()));

        // A start that fails leaves it off, and says why.
        mode.set(false, &mut collector);
        refuses.store(true, Ordering::Release);
        mode.set(true, &mut collector);
        let failed = mode.read(&collector, AT(4), None);
        assert!(!failed.on);
        assert_eq!(failed.failed.as_deref(), Some("no session"));
        assert_eq!(
            collector.status(),
            "Events off (stopped with F12, the rights stay): scanning every 2s"
        );
    }

    #[test]
    fn without_the_rights_all_is_as_it_was() {
        let (source, (counters, open, opened, _)) = fake(false);
        let (mut mode, mut collector) = Mode::start(source, "admin");
        assert_eq!(
            collector.status(),
            "Events off (needs admin): scanning every 2s"
        );
        // Asked all the same, it stays off and opens nothing.
        mode.set(true, &mut collector);
        counters.add(7, Figure::Sent, 9);
        let shown = mode.read(&collector, AT(1), None);
        assert!(!shown.held && !shown.on);
        assert_eq!(shown.of([7]), None);
        assert_eq!(opened.load(Ordering::Acquire), 0);
        assert!(!open.load(Ordering::Acquire));
        assert_eq!(
            collector.status(),
            "Events off (needs admin): scanning every 2s"
        );
    }

    #[test]
    fn a_feed_that_ends_takes_its_figures_with_it() {
        let (source, (counters, ..)) = fake(true);
        let (mut mode, mut collector) = Mode::start(source, "admin");
        counters.add(7, Figure::Sent, 9);
        assert_eq!(mode.read(&collector, AT(1), None).sums.len(), 1);
        // The made-up feed has no sender: the first tick finds it ended.
        collector.tick(None);
        let shown = mode.read(&collector, AT(2), None);
        assert_eq!(
            collector.status(),
            "Events off (made up ended): scanning every 2s"
        );
        assert!(shown.held && !shown.on);
        assert_eq!(shown.of([7]), None);
        assert!(shown.sums.is_empty());
    }

    #[test]
    fn the_counters_are_bounded_and_never_wrap() {
        let counters = Counters::default();
        for pid in 0..MAX_PIDS as u32 + 10 {
            counters.add(pid, Figure::Written, 1);
        }
        // One that is counted already keeps counting.
        counters.add(3, Figure::Written, u64::MAX);
        let (all, by_pid) = counters.take();
        assert_eq!(by_pid.len(), MAX_PIDS);
        assert_eq!(by_pid[&3].written, u64::MAX);
        assert_eq!(all.written, u64::MAX);
        assert!(!by_pid.contains_key(&(MAX_PIDS as u32)));
        // Taken is gone.
        assert_eq!(counters.take(), (Bytes::default(), BTreeMap::new()));
    }
}

#[cfg(test)]
mod start_tests {
    use super::*;

    /// It has the rights, and the session does not start.
    struct Broken;
    impl Source for Broken {
        fn held(&self) -> bool {
            true
        }
        fn open(&mut self) -> io::Result<Feed> {
            Err(io::Error::other("no session"))
        }
    }

    #[test]
    fn a_start_that_fails_with_the_rights_says_why_and_not_that_they_are_missing() {
        let (mut mode, collector) = Mode::start(Box::new(Broken), "admin");
        assert_eq!(
            collector.status(),
            "Events off (no session): scanning every 2s"
        );
        let shown = mode.read(&collector, Duration::ZERO, None);
        assert!(shown.held && !shown.on);
        assert_eq!(shown.failed.as_deref(), Some("no session"));
    }
}
