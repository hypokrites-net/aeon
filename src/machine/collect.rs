// SPDX-License-Identifier: BSD-3-Clause
//! Reading on a thread of its own, and one writer of the records however many
//! Aeons run.
use super::grade::{self, Report};
use super::lineage::Seen;
use super::load::{Load, Meter, Missing, Sample};
use super::rules::{self, Key};
use super::{stretch, text};
use crate::HeldLock;
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::{Duration, Instant},
};

const LOCK: &str = "machine.lock";

/// Who writes the records.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Recording {
    /// Nobody: nothing was started.
    #[default]
    No,
    /// `aeon machine off`: nothing is read either.
    Off,
    /// This Aeon.
    Here,
    /// Another Aeon, which this one leaves it to.
    Elsewhere,
}

/// The newest figures, as plain data.
#[derive(Clone, Debug, Default)]
pub struct Reading {
    pub at: Option<DateTime<Utc>>,
    pub recording: Recording,
    /// None before the second reading, after a sleep, and when it is off.
    pub load: Option<Load>,
    /// The grades by the records of the last days.
    pub report: Arc<Report>,
    /// What shows as "-", with the reason for Help.
    pub missing: Missing,
}

impl Reading {
    /// The load as one line of JSON, with its time.
    pub fn line(&self) -> Option<String> {
        let mut line = serde_json::to_value(self.load.as_ref()?).ok()?;
        line["at"] = crate::clock::millis(self.at?).into();
        Some(crate::canonical::text(&line))
    }
}

/// Fills a sample with what the system tells.
type Source = Box<dyn FnMut(&mut Sample) + Send>;

#[cfg(windows)]
fn native() -> Source {
    let mut source = super::windows::Source::default();
    Box::new(move |s| source.sample(s))
}

#[cfg(target_os = "linux")]
fn native() -> Source {
    let (hz, page) = (crate::run::clock_ticks(), crate::run::page_bytes());
    let mut source = super::linux::Source::new(crate::live::proc::Proc, hz, page);
    Box::new(move |s| source.sample(s))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn native() -> Source {
    Box::new(|s| {
        s.miss(
            "everything",
            "Aeon reads the load on Windows and Linux only",
        )
    })
}

/// A sample at this moment, by both clocks.
fn sample(source: &mut Source, start: Instant) -> Sample {
    let mut sample = Sample {
        at: start.elapsed(),
        wall: crate::clock::now(),
        ..Default::default()
    };
    source(&mut sample);
    if let Some(watch) = WATCH.get() {
        sample.between = std::mem::take(&mut *open(&watch.lists));
    }
    sample
}

fn seconds(key: Key) -> Duration {
    Duration::from_secs_f64(rules::limit(key))
}

/// The time to the next reading: longer where one takes long, so that all
/// stay under 1% of a core.
pub(super) fn wait(took: Duration) -> Duration {
    (took * 150).clamp(seconds(Key::Sample), seconds(Key::Sample) * 6)
}

/// Makes readings of samples and keeps the records.
pub(super) struct Collector {
    state: PathBuf,
    meter: Meter,
    gather: stretch::Gather,
    lock: Option<HeldLock>,
    last: Option<(Duration, DateTime<Utc>)>,
    report: Arc<Report>,
    /// When the records were read last, and pruned.
    read: Option<Duration>,
    pruned: Option<Duration>,
    trouble: Option<String>,
}

impl Collector {
    pub fn new(state: &Path) -> Self {
        Self {
            state: state.to_owned(),
            meter: Meter::default(),
            gather: Default::default(),
            lock: None,
            last: None,
            report: Default::default(),
            read: None,
            pruned: None,
            trouble: None,
        }
    }

    /// One reading, by `sample` unless it is switched off.
    pub fn step(&mut self, sample: impl FnOnce() -> Sample) -> Reading {
        if !text::on(&self.state) {
            self.end();
            *self = Self::new(&self.state);
            return Reading {
                recording: Recording::Off,
                ..Default::default()
            };
        }
        self.take_lock();
        let sample = sample();
        let (at, wall) = (sample.at, sample.wall);
        let mut missing = sample.missing.clone();
        let last = self.last.replace((at, wall));
        // The clock was set: what follows is another time.
        if last.is_some_and(|(then, old)| !stretch::steady(old, wall, at.saturating_sub(then))) {
            self.end();
        }
        let load = self.meter.read(sample, seconds(Key::Gap));
        // Only who writes gathers.
        if let Some(load) = load.as_ref().filter(|_| self.lock.is_some())
            && let Some(done) = self.gather.add(load, wall)
        {
            self.write(&done);
        }
        if self
            .pruned
            .is_none_or(|t| at - t >= Duration::from_secs(86_400))
            && self.lock.is_some()
        {
            self.pruned = Some(at);
            self.note(stretch::prune(&self.state, wall));
        }
        // Another Aeon's records too, once in a stretch.
        if self.read.is_none_or(|t| at - t >= seconds(Key::Stretch)) {
            self.read = Some(at);
            let read = stretch::read(&self.state, wall);
            let done = read.map(|all| self.report = Arc::new(grade::report(&all)));
            // That it can be read does not mend a line that was not written.
            if done.is_err() {
                self.note(done);
            }
        }
        if let Some(why) = &self.trouble {
            missing.insert("records", why.clone());
        }
        Reading {
            at: Some(wall),
            recording: match self.lock {
                Some(_) => Recording::Here,
                None => Recording::Elsewhere,
            },
            load,
            report: self.report.clone(),
            missing,
        }
    }

    fn take_lock(&mut self) {
        if self.lock.is_some() {
            return;
        }
        let state = &self.state;
        let open = fs::create_dir_all(state).and_then(|()| {
            let mut file = fs::OpenOptions::new();
            file.create(true).truncate(false).write(true);
            file.open(state.join(LOCK))
        });
        match open.and_then(HeldLock::try_new) {
            Ok(lock) => self.lock = lock,
            Err(e) => self.trouble = Some(e.to_string()),
        }
    }

    /// The newest success or failure with the records is the one shown.
    fn note(&mut self, done: io::Result<()>) {
        self.trouble = done.err().map(|e| e.to_string());
    }

    fn write(&mut self, done: &stretch::Stretch) {
        self.note(stretch::append(&self.state, done));
        // The grades follow at once.
        self.read = None;
    }

    /// Write what the open stretch has so far.
    pub fn end(&mut self) {
        if let Some(done) = self.gather.end() {
            self.write(&done);
        }
    }
}

struct Watch {
    latest: Arc<Mutex<Arc<Reading>>>,
    /// What [`listed`] was given since the last reading.
    lists: Mutex<Vec<Seen>>,
    stop: Sender<()>,
    ended: Mutex<Receiver<()>>,
}

static WATCH: OnceLock<Watch> = OnceLock::new();

/// Read in the background from now on, with the records in this state
/// folder. A second call changes nothing.
pub fn start(state: &Path) {
    WATCH.get_or_init(|| {
        let latest: Arc<Mutex<Arc<Reading>>> = Default::default();
        let (stop, stopped) = channel();
        let (end, ended) = channel();
        let (shown, state) = (latest.clone(), state.to_owned());
        let work = move || {
            let began = Instant::now();
            let mut source = native();
            run(
                &state,
                &stopped,
                None,
                || sample(&mut source, began),
                |r| {
                    *open(&shown) = Arc::new(r);
                },
            );
            let _ = end.send(());
        };
        // Without a thread there are no figures, and all shows as "-".
        let _ = std::thread::Builder::new()
            .name("aeon-machine".into())
            .spawn(work);
        Watch {
            latest,
            lists: Mutex::default(),
            stop,
            ended: Mutex::new(ended),
        }
    });
}

fn open<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The view made a list of all processes: it may show who started what,
/// where that one ends before the next reading.
pub(crate) fn listed(list: &crate::Snapshot) {
    let Some(watch) = WATCH.get() else { return };
    let off = open(&watch.latest).recording == Recording::Off;
    note(&mut open(&watch.lists), list, off);
}

pub(super) fn note(lists: &mut Vec<Seen>, list: &crate::Snapshot, off: bool) {
    /// Some minutes of a view's lists; nobody takes them for so long only
    /// where the reading stands still.
    const MOST: usize = 1 << 17;
    if off || lists.len() > MOST {
        lists.clear();
    }
    if !off {
        lists.extend(list.processes.iter().map(|(&pid, p)| Seen {
            pid,
            start: p.start,
            parent: p.parent,
        }));
    }
}

/// The newest figures; it never waits. Empty before [`start`] and until the
/// first reading is there.
pub fn reading() -> Arc<Reading> {
    let latest = WATCH.get().map(|w| open(&w.latest).clone());
    latest.unwrap_or_default()
}

/// End the reading and write what the open stretch holds.
pub fn leave() {
    let Some(watch) = WATCH.get() else { return };
    let _ = watch.stop.send(());
    let _ = open(&watch.ended).recv_timeout(Duration::from_secs(1));
}

/// Readings until told to stop, or for so long.
fn run(
    state: &Path,
    stopped: &Receiver<()>,
    most: Option<Duration>,
    mut sample: impl FnMut() -> Sample,
    mut show: impl FnMut(Reading),
) {
    let mut collector = Collector::new(state);
    let began = Instant::now();
    loop {
        let start = Instant::now();
        show(collector.step(&mut sample));
        let took = start.elapsed();
        let left = most.map(|m| m.saturating_sub(began.elapsed()));
        let next = wait(took).saturating_sub(took);
        let next = left.map_or(next, |left| next.min(left));
        let over = left.is_some_and(|l| l.is_zero());
        if over || !matches!(stopped.recv_timeout(next), Err(RecvTimeoutError::Timeout)) {
            break;
        }
    }
    collector.end();
}

/// `aeon machine record`: the same in the foreground, where no view runs.
/// `show` gets every reading.
pub fn record(
    state: &Path,
    most: Option<Duration>,
    mut show: impl FnMut(&Reading),
) -> io::Result<()> {
    match recording(state) {
        Recording::Off => return Err(io::Error::other(text::OFF)),
        Recording::Elsewhere => return Err(io::Error::other("another Aeon records already")),
        Recording::No | Recording::Here => {}
    }
    let began = Instant::now();
    let mut source = native();
    // Nobody tells this one to stop; the user ends it.
    let (_never, stopped) = channel();
    run(
        state,
        &stopped,
        most,
        || sample(&mut source, began),
        |r| show(&r),
    );
    Ok(())
}

/// The load over the next second.
pub(super) fn now() -> (Option<Load>, Missing) {
    let start = Instant::now();
    let mut source = native();
    let mut meter = Meter::default();
    meter.read(sample(&mut source, start), Duration::MAX);
    std::thread::sleep(Duration::from_secs(1));
    let sample = sample(&mut source, start);
    let missing = sample.missing.clone();
    (meter.read(sample, Duration::MAX), missing)
}

/// Whether an Aeon writes records now. Nothing is made for the question.
pub(super) fn recording(state: &Path) -> Recording {
    if !text::on(state) {
        return Recording::Off;
    }
    let lock = fs::OpenOptions::new().write(true).open(state.join(LOCK));
    match lock.and_then(HeldLock::try_new) {
        Ok(None) => Recording::Elsewhere,
        _ => Recording::No,
    }
}
