// SPDX-License-Identifier: BSD-3-Clause
//! The view's own thread: it takes keys and clicks, draws, and swaps in what
//! the other threads found. It reads no file, starts no program and waits for
//! nobody, so a key shows its effect at once however long a look takes.
use super::{
    Snapshot,
    choices::Choices,
    errand::{Done, Errand},
    hold::End,
    interrupt::Signal,
    keys::Decoder,
    panels::THEMES,
    pulse::{self, Beat},
    render,
    screen::FrameDiff,
};
use crate::{
    Lifetime,
    resident::{Face, Seen},
    run::acts::Target,
    sessions::Quota,
};
use std::{
    io::{self, Write},
    path::Path,
    sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel},
    time::{Duration, Instant},
};

/// The least time between two looks. The list of all processes, the sessions
/// and the records cost far more than the figures that follow the delay.
const LOOK: Duration = Duration::from_secs(1);

/// From one look to the next, for this delay.
fn between(delay: Duration) -> Duration {
    delay.max(LOOK)
}

/// How often signals and the size of the terminal are looked at.
const POLL: Duration = Duration::from_millis(100);
/// What tells the Escape key from a sequence that starts with it.
pub(super) const PAUSE: Duration = Duration::from_millis(20);
/// Events that wait are handled together before one redraw, up to so many.
const TOGETHER: usize = 64;
/// How long the end waits for a thread, which may have an OS session to close.
const LEAVE: Duration = Duration::from_secs(3);

pub(super) enum Event {
    Byte(io::Result<u8>),
    /// Nothing more will be typed.
    End,
    Look(io::Result<Box<Snapshot>>),
    Beat(Beat),
    Done(Done),
}

/// What a look is asked with.
#[derive(Default)]
pub(super) struct Question {
    /// Scan the runs again, too.
    pub renew: bool,
    /// Read who writes to the ledger: its page is open.
    pub ledger: bool,
    /// Account figures that no store holds.
    pub found: Vec<Quota>,
    /// F12: start the admin readings, or stop them.
    pub admin: Option<bool>,
}

/// What the view's thread asks of the others, and what it hears from them.
pub(super) struct Desk<'a> {
    pub events: Receiver<Event>,
    pub look: &'a dyn Fn(Question),
    pub beat: &'a dyn Fn(Vec<Lifetime>),
    pub errand: &'a dyn Fn(Errand),
    pub size: &'a dyn Fn() -> (u16, u16),
    pub signal: &'a dyn Fn() -> Option<Signal>,
    /// Gives the terminal back, stops, and takes it again.
    pub suspend: &'a dyn Fn() -> io::Result<()>,
    /// Has the system ask for the rights of admin mode. true: it asked on
    /// the terminal, which was given back and taken again.
    pub ask: &'a dyn Fn() -> io::Result<bool>,
    pub logs: &'a Path,
    /// Where the choices and the account figures are kept; None: neither is.
    pub state: Option<&'a Path>,
    /// What the view sees of its window, when it can live without one.
    pub window: &'a dyn Fn() -> Seen,
    /// Lets the window go and leaves the view running. False: it cannot.
    pub part: &'a dyn Fn() -> bool,
    /// What the terminal of the window can show, where it said so.
    pub face: &'a dyn Fn() -> Option<Face>,
}

/// How often the figures are read: while no window shows them, less often.
fn pace(delay: Duration, away: bool) -> Duration {
    match away {
        true => delay.max(crate::resident::AWAY),
        false => delay,
    }
}

/// What `b` says where the view ends with its window.
const STAYS: &str = "Here Aeon ends with this window: nothing to leave in the background";

/// One question at a time: the next one never starts before the answer, and
/// time missed is not made up for.
#[derive(Default)]
struct Turn {
    /// When it was asked last; None: ask now.
    asked: Option<Instant>,
    open: Option<Instant>,
    took: Duration,
}

impl Turn {
    /// Whether to ask now.
    fn begin(&mut self, now: Instant, every: Duration) -> bool {
        let due = self.open.is_none() && self.left(now, every).is_zero();
        if due {
            (self.asked, self.open) = (Some(now), Some(now));
        }
        due
    }

    fn end(&mut self, now: Instant) {
        if let Some(since) = self.open.take() {
            self.took = now - since;
        }
    }

    /// Until the next question, while none is open.
    fn left(&self, now: Instant, every: Duration) -> Duration {
        match self.asked {
            Some(at) if self.open.is_none() => (at + every).saturating_duration_since(now),
            Some(_) => Duration::MAX,
            None if self.open.is_some() => Duration::MAX,
            None => Duration::ZERO,
        }
    }

    /// How long it takes, when that is longer than it should.
    fn late(&self, now: Instant, every: Duration) -> Option<Duration> {
        let took = self.open.map_or(self.took, |since| now - since);
        Some(took.max(self.took)).filter(|t| *t > every)
    }
}

/// Until the view is closed.
pub(super) fn watch(desk: &Desk, out: &mut impl Write, s: &mut Snapshot) -> io::Result<()> {
    let mut kept = s.view.choices();
    let result = turns(desk, out, s, &mut kept);
    let new = s.view.choices().since(&kept);
    if let Some(state) = desk.state.filter(|_| new != Choices::default()) {
        Errand::Keep(state.to_owned(), new).run();
    }
    result
}

fn turns(
    desk: &Desk,
    out: &mut impl Write,
    s: &mut Snapshot,
    kept: &mut Choices,
) -> io::Result<()> {
    let (mut look, mut beat) = (Turn::default(), Turn::default());
    // An errand changed something while a look was under way.
    let mut stale = false;
    let mut renew = false;
    let mut keeping = None;
    let mut decoder = Decoder::default();
    let mut escape: Option<Instant> = None;
    let mut drawn = FrameDiff::default();
    let mut base = None;
    // No window has the view: nothing is drawn.
    let mut away = false;
    loop {
        let every = pace(s.view.delay.time(), away);
        let now = Instant::now();
        let late = [beat.late(now, every), look.late(now, between(every))];
        s.view.late = late.into_iter().flatten().max();
        s.view.accounts.tick(now);
        if !away {
            let (frame, offset) = render(s);
            s.place(offset);
            let theme = s.view.board.as_ref().and_then(|b| b.base());
            if theme != base {
                base = theme;
                if let Some(theme) = theme {
                    out.write_all(THEMES[theme].base().as_bytes())?;
                }
            }
            drawn.draw(out, &frame, s.size)?;
        }
        loop {
            match (desk.window)() {
                Seen::New(delay) => {
                    // Another terminal: all of the frame, in its size.
                    away = false;
                    base = None;
                    drawn = FrameDiff::default();
                    s.view.delay = super::Delay::new(delay).unwrap_or(s.view.delay);
                    s.resize((desk.size)());
                    // What the terminal can show is no choice of the user.
                    let before = s.view.choices();
                    s.meet((desk.face)());
                    let after = s.view.choices();
                    for known in keeping.iter_mut().chain([&mut *kept]) {
                        known.follow(&before, &after);
                    }
                    break;
                }
                Seen::Away => away = true,
                Seen::Here => {}
            }
            match (desk.signal)() {
                Some(Signal::End) => return Ok(()),
                Some(Signal::Stop) => {
                    (desk.suspend)()?;
                    base = None;
                    drawn = FrameDiff::default();
                    break;
                }
                Some(Signal::Redraw) => {
                    drawn = FrameDiff::default();
                    s.resize((desk.size)());
                    break;
                }
                None => {}
            }
            let now = Instant::now();
            let every = pace(s.view.delay.time(), away);
            if beat.begin(now, every) {
                (desk.beat)(pulse::shown(s.agents.as_ref()));
            }
            // F12 does not wait for the delay.
            if s.view.admin.is_some() {
                look.asked = None;
            }
            if look.begin(now, between(every)) {
                (desk.look)(Question {
                    renew: std::mem::take(&mut renew),
                    ledger: s.view.page.is_some(),
                    found: std::mem::take(&mut s.view.found),
                    admin: s.view.admin.take(),
                });
            }
            if let Some(state) = desk.state {
                let due = s.view.accounts.due(now, state);
                if !due.is_empty() {
                    due.into_iter().for_each(desk.errand);
                    break;
                }
            }
            // A second less on a countdown.
            if s.view.accounts.tick(now) {
                break;
            }
            let pause = escape.map_or(Duration::MAX, |t| {
                (t + PAUSE).saturating_duration_since(now)
            });
            let wait = POLL
                .min(beat.left(now, every))
                .min(look.left(now, between(every)))
                .min(pause);
            let mut next = match desk.events.recv_timeout(wait) {
                Ok(event) => Some(event),
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
                Err(RecvTimeoutError::Timeout) if pause.is_zero() => None,
                Err(RecvTimeoutError::Timeout) if s.resize((desk.size)()) => break,
                Err(RecvTimeoutError::Timeout) => continue,
            };
            if next.is_none() {
                escape = None;
                if let Some(key) = decoder.feed(None)
                    && s.handle(key, desk.logs)
                    && s.ends()
                {
                    return Ok(());
                }
            }
            let mut handled = 0;
            while let Some(event) = next {
                match event {
                    Event::End => return Ok(()),
                    Event::Byte(byte) => {
                        let key = decoder.feed(Some(byte?));
                        escape = decoder.pausing().then(Instant::now);
                        let end = match (key, &decoder) {
                            (Some(_), &Decoder::Click(x, y)) => {
                                decoder = Decoder::default();
                                s.click(x, y, desk.logs)
                            }
                            (Some(key), &Decoder::Wheel(x, y)) => {
                                decoder = Decoder::default();
                                s.wheel(key, (x, y), desk.logs)
                            }
                            (None, &Decoder::Drag(x, y)) => {
                                decoder = Decoder::default();
                                s.drag((x, y), desk.logs);
                                false
                            }
                            (None, &Decoder::Release) => {
                                decoder = Decoder::default();
                                s.release();
                                false
                            }
                            (None, &Decoder::Letter(c)) => {
                                decoder = Decoder::default();
                                s.letter(c, desk.logs);
                                false
                            }
                            (Some(key), _) => s.handle(key, desk.logs),
                            (None, _) => false,
                        };
                        if end && s.ends() {
                            return Ok(());
                        }
                    }
                    Event::Look(next) => {
                        look.end(Instant::now());
                        if s.view.waiting {
                            // The processes are known now: their first beat.
                            beat.asked = None;
                        }
                        s.swap(*next?, std::mem::take(&mut stale), desk.logs);
                    }
                    Event::Beat(news) => {
                        beat.end(Instant::now());
                        s.beat(news);
                    }
                    Event::Done(done) => {
                        if matches!(done, Done::Kept(_))
                            && let Some(new) = keeping.take()
                        {
                            *kept = new;
                        }
                        let before = matches!(done, Done::Settings(..)).then(|| s.view.choices());
                        if s.done(done, Instant::now()) {
                            stale = look.open.is_some();
                            renew = true;
                            look.asked = None;
                        }
                        // What the view follows there is in the file already.
                        if let Some(before) = before {
                            let after = s.view.choices();
                            for known in keeping.iter_mut().chain([&mut *kept]) {
                                known.follow(&before, &after);
                            }
                        }
                    }
                }
                // What becomes of the runs is answered, or they have ended.
                if s.view.end == End::Now {
                    return Ok(());
                }
                handled += 1;
                let more = handled < TOGETHER;
                next = more.then(|| desk.events.try_recv().ok()).flatten();
            }
            s.resize((desk.size)());
            if std::mem::take(&mut s.view.leave) && !(desk.part)() {
                s.view.said = Some(STAYS.into());
            }
            for errand in s.errands() {
                (desk.errand)(errand);
            }
            if std::mem::take(&mut s.view.ask) {
                if (desk.ask)()? {
                    base = None;
                    drawn = FrameDiff::default();
                }
                s.asked();
            }
            if let Some(state) = desk.state
                && s.view.choices() != *kept
                && keeping.is_none()
            {
                let new = s.view.choices();
                (desk.errand)(Errand::Keep(state.to_owned(), new.since(kept)));
                keeping = Some(new);
            }
            break;
        }
    }
}

impl Snapshot {
    /// Take the figures of a new look and keep everything the user did: the
    /// row, the folds, the open menu or form, the typed text and the place.
    fn swap(&mut self, mut next: Snapshot, stale: bool, logs: &Path) {
        let first = self.view.waiting;
        let old = match self.view.board.is_some() && !first {
            true => self.jobs_now(),
            false => Vec::new(),
        };
        next.view = std::mem::take(&mut self.view);
        next.view.waiting = false;
        // A look asked before F12 does not know of it yet.
        if let Some(on) = next.view.admin {
            next.admin_asked(on);
        }
        (next.size, next.offset) = (self.size, self.offset);
        if stale {
            next.strikes = self.strikes.clone();
            next.outcomes = next.outcomes.judged(&next.strikes);
            next.standing.extend(std::mem::take(&mut self.standing));
        } else {
            // A task that is no run is halted for good, and the look knows.
            let known = |target: &Target| match target {
                Target::Run(run, _) => {
                    next.zombies.iter().any(|z| z.run == *run)
                        || next.living.iter().any(|r| r.run == *run)
                        || next.pauses.runs.iter().any(|r| r.id == *run)
                }
                Target::Tree(..) => false,
            };
            next.view.stopped.retain(known);
        }
        if let Some(beat) = &next.view.beat {
            next.now = next.now.max(beat.now);
            if let Some(frame) = &mut next.agents {
                beat.apply(frame);
            }
        }
        *self = next;
        self.look_at_pause();
        self.part(old);
        self.reconcile();
        self.load_detail(logs);
    }

    fn beat(&mut self, beat: Beat) {
        self.now = self.now.max(beat.now);
        if let Some(frame) = &mut self.agents {
            beat.apply(frame);
        }
        self.view.beat = Some(beat);
        self.sample(crate::machine::reading());
        self.reconcile();
        self.refresh_detail();
    }

    /// Where the list stands once the selected row is on screen.
    pub(super) fn settle(&mut self) {
        self.place(render(self).1);
    }

    fn place(&mut self, offset: usize) {
        // A window has a place of its own.
        if self.view.page.is_some() || self.over().is_some() {
            return;
        }
        match &mut self.view.window {
            // What is behind it stays where it is.
            Some(window) if window.open => window.offset = offset,
            Some(_) => {}
            None => self.offset = offset,
        }
    }
}

/// A thread that answers questions into the view's channel.
pub(super) struct Reader<Q> {
    ask: Option<Sender<Q>>,
    over: Receiver<()>,
}

impl<Q: Send + 'static> Reader<Q> {
    /// `make` runs on the thread: what it opens the view does not wait for.
    pub fn new<R: FnMut(Q) -> Event>(
        name: &str,
        events: SyncSender<Event>,
        make: impl FnOnce() -> R + Send + 'static,
    ) -> io::Result<Self> {
        let (ask, asks) = channel();
        let (tell, over) = channel::<()>();
        let work = move || {
            let _tell = tell;
            let _fault = Fault(events.clone());
            let mut read = make();
            for question in asks {
                if events.send(read(question)).is_err() {
                    break;
                }
            }
        };
        let thread = std::thread::Builder::new().name(name.into());
        thread.spawn(work)?;
        Ok(Self {
            ask: Some(ask),
            over,
        })
    }

    pub fn ask(&self, question: Q) {
        if let Some(ask) = &self.ask {
            let _ = ask.send(question);
        }
    }
}

impl<Q> Drop for Reader<Q> {
    fn drop(&mut self) {
        self.ask = None;
        let _ = self.over.recv_timeout(LEAVE);
    }
}

/// A reader that ends by a fault of its own ends the view, too: figures that
/// stand still would look like news.
struct Fault(SyncSender<Event>);

impl Drop for Fault {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let why = io::Error::other("a reader of the live view ended by a fault");
            let _ = self.0.send(Event::Look(Err(why)));
        }
    }
}

#[cfg(test)]
#[path = "watch_tests.rs"]
mod tests;
