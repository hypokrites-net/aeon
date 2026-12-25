// SPDX-License-Identifier: BSD-3-Clause
//! What a look reads of the machine and the records.
use super::{
    Commands, Snapshot, Time, ended, feed, hosted, jobs, limits, load, origin, outcomes::Ends,
    runs, sample_agents, watch::Question, writers, zombies,
};
use crate::{
    history::storage,
    instances::{AgentRow, LiveRow, Store},
    ledger::own,
    run::{acts, condition::Zombie, slow},
    store::kept::Kept,
    strike::Strikes,
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

// Offline process snapshot. Never fall back to host sampling on bad input.
pub(super) fn offline(raw: &str) -> io::Result<crate::Frame> {
    type Row = (u32, Option<u32>, u64, String, Option<u64>);
    let mut sample = crate::Snapshot::default();
    for (pid, parent, start, image, resident_bytes) in serde_json::from_str::<Vec<Row>>(raw)? {
        let process = crate::ProcessSample {
            parent,
            start,
            resident_bytes,
            entry: crate::recognize(&image, &[]),
            command: Some(crate::Command {
                image,
                ..Default::default()
            }),
            ..Default::default()
        };
        if sample.processes.insert(pid, process).is_some() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "duplicate PID"));
        }
    }
    Ok(crate::Reducer::default().reduce(sample))
}

/// A process the observer recorded as an agent (aider under Python, say)
/// is a tree of its own even when its image is not one `recognize` knows.
pub(super) fn mark_live(sample: &mut crate::Snapshot, live: &[LiveRow]) {
    for row in live {
        if let Some(p) = sample.processes.get_mut(&row.pid)
            && p.entry.is_none()
        {
            p.entry = Some(crate::Entry::Manual(crate::Agent::Other));
        }
    }
}

/// The store's agents and those of its live rows that this Aeon's sweep knows,
/// too. The view that stays open takes the other rows out of the store, once;
/// a print or a command leaves them to the view that may be reading them.
pub(super) fn first_rows(
    view: bool,
    known: &[u32],
    store: &Store,
) -> io::Result<(Vec<AgentRow>, Vec<LiveRow>)> {
    if view {
        store.keep_live(known)?;
    }
    let (agents, mut rows) = feed::read_store(store)?;
    rows.retain(|row| known.contains(&row.pid));
    Ok((agents, rows))
}

/// How long a print waits for each reader that has a thread of its own.
const PRINT_WAIT: Duration = Duration::from_secs(2);

/// The process snapshot to show instead of the machine's own processes.
pub(super) fn replayed(
    get: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Result<Option<String>, io::ErrorKind> {
    get("AEON_PROCESS_SNAPSHOT")
        .filter(|v| !v.is_empty())
        .map(|s| s.into_string().map_err(|_| io::ErrorKind::InvalidData))
        .transpose()
}

/// `aeon freeze|resume|halt|priority`: the same as in the view, for the run or
/// task of this name. `logs` is a folder of run logs to look in instead of
/// what the event log knows.
pub fn command(
    deed: acts::Deed,
    name: &str,
    logs: Option<&std::path::Path>,
) -> Result<String, String> {
    let state = crate::store::default_root();
    let found = acts::find(name, &state, logs).map_err(|e| e.to_string())?;
    let (target, called) = match (found, logs) {
        (Some(found), _) => found,
        (None, Some(_)) => return Err(format!("no run or task {name} is running")),
        (None, None) => Look::new(false, false)
            .and_then(|mut look| look.look((0, 0), Default::default()))
            .map(|mut s| s.find(deed, name))
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("no run or task {name} is running"))??,
    };
    if let (acts::Deed::Slow(_), Some(pid)) = (deed, acts::first(&target))
        && acts::standing(&[pid])
            .get(&pid)
            .is_some_and(|is| is.one_way)
    {
        eprintln!("Aeon: full speed later will need CAP_SYS_NICE");
    }
    acts::act(deed, &target, &called, &mut acts::Os::default())
}

/// A target by its name: what it is and what it is called, or why not.
pub(super) type Found = Result<(acts::Target, String), String>;

/// Which runs of the state dir do not count, or why nobody can say: without
/// all of the records there are no figures of the day.
pub(super) fn strikes(state: Option<&Path>) -> (Option<Arc<Strikes>>, Option<String>) {
    match state.map_or_else(|| Ok(Arc::default()), Strikes::load) {
        Ok(strikes) => (Some(strikes), None),
        Err(why) => (None, Some(format!("the ledger cannot be read: {}", why.0))),
    }
}

/// Whether the view answers dispatch requests: with the rights of the system
/// it answers none, and they wait for a normal Aeon.
pub(super) fn serves(view: bool, rights: bool) -> bool {
    view && !rights
}

/// Whether the installed tools are asked for their versions: each is a
/// program that the account could have changed, so not with the rights.
pub(super) fn scans(view: bool, rights: bool) -> bool {
    view && !rights
}

/// Makes a [`Snapshot`] of what the machine and the records say, and keeps
/// what the next one needs. It opens much, so it is made on the thread that
/// uses it.
pub(super) struct Look {
    /// It listens as long as looks are asked for.
    _dispatch: Option<crate::discover::dispatch::Server>,
    start: Instant,
    /// For the view that stays open, not for a print or a command.
    view: bool,
    /// The view shows panels.
    panels: bool,
    /// The processes to show in place of the machine's own.
    replay: Option<String>,
    state: Option<PathBuf>,
    processes: Commands,
    reducer: crate::Reducer,
    collector: Option<crate::observe::Collector>,
    /// Admin mode, where there is a collector.
    admin: Option<crate::observe::admin::Mode>,
    instances: Option<Store>,
    /// The live rows of the store were compared with the processes.
    swept: bool,
    /// Pids of the live rows, for the dispatch listener's tree check.
    roots: Arc<Mutex<Vec<u32>>>,
    scanner: crate::discover::Scanner,
    watch: feed::Watch,
    load: load::Load,
    events: Kept<feed::Events>,
    readings: crate::store::Readings,
    diffs: runs::Diffs,
    readers: Option<hosted::Readers>,
    limits: Option<limits::Limits>,
    ledger: writers::Reader,
    scans: zombies::Scans,
    parents: zombies::Sessions,
    /// The runs in order, of the last look and of the one before.
    pasts: [Arc<ended::Past>; 2],
    ends: Ends,
}

/// What the list of the processes says, with the rows of the store.
#[derive(Default)]
struct Sweep {
    recorded: Vec<AgentRow>,
    live: Vec<LiveRow>,
    agents: Option<crate::Frame>,
    origins: BTreeMap<u32, origin::Origin>,
    commands: BTreeSet<u32>,
    hz: u64,
    /// Agents whose session is gone.
    alone: Vec<Zombie>,
    admin: crate::observe::admin::Shown,
}

impl Look {
    pub fn new(view: bool, panels: bool) -> io::Result<Self> {
        let start = Instant::now();
        let replay = replayed(|key| std::env::var_os(key))?;
        let real = replay.is_none();
        let state = storage::state_dir().ok();
        // Events first, the 2 s scan without privilege; the first tick sweeps.
        // With the rights of the system that is admin mode, on from the start;
        // without them F12 has the system ask for a helper that has them.
        use crate::observe::{NEEDS, admin};
        let (admin, collector) = real
            .then(|| admin::Mode::start(crate::observe::helper::source(), NEEDS))
            .unzip();
        let instances = state.as_deref().filter(|_| real);
        let instances = instances.and_then(|dir| Store::open(dir).ok());
        let root = crate::store::default_root();
        let roots = Arc::<Mutex<Vec<u32>>>::default();
        // Where nobody can say which ledger it is, nothing is asked for it.
        let rights = crate::rights::held();
        let serves = serves(view && real && state.is_some(), rights);
        let dispatch = serves.then(|| dispatch_server(&root, roots.clone()));
        Ok(Self {
            _dispatch: dispatch.flatten(),
            start,
            view,
            panels,
            replay,
            processes: Commands::default(),
            reducer: crate::Reducer::default(),
            collector,
            admin,
            instances,
            swept: false,
            roots,
            scanner: crate::discover::Scanner::new(root),
            watch: feed::Watch::default(),
            load: load::Load::default(),
            events: Kept::default(),
            readings: crate::store::Readings::default(),
            diffs: runs::Diffs::new(runs::git_diff),
            readers: real.then(hosted::Readers::new),
            limits: real.then(limits::Limits::new),
            ledger: writers::Reader::default(),
            scans: zombies::Scans::new(state.clone().filter(|_| real)),
            parents: zombies::Sessions::default(),
            pasts: Default::default(),
            ends: Ends::default(),
            state,
        })
    }

    fn rows(&self) -> io::Result<(Vec<AgentRow>, Vec<LiveRow>)> {
        match (&self.instances, &self.state) {
            (Some(store), _) => feed::read_store(store),
            (None, Some(dir)) if dir.join(crate::instances::FILE).is_file() => {
                feed::read_store(&Store::open(dir)?)
            }
            _ => Ok(Default::default()),
        }
    }

    fn sweep(&mut self, now: Time, admin: Option<bool>) -> io::Result<Sweep> {
        if let Some(raw) = &self.replay {
            let (recorded, live) = self.rows()?;
            return Ok(Sweep {
                recorded,
                live,
                agents: Some(offline(raw)?),
                ..Sweep::default()
            });
        }
        let mut sweep = Sweep::default();
        let sample = self.processes.sample(self.start.elapsed());
        if let Ok(sample) = &sample {
            sweep.origins = origin::read(sample);
            sweep.commands = origin::commands(sample);
            sweep.hz = sample.process_ticks_per_second;
            crate::machine::listed(sample);
            sweep.alone = self.parents.look(sample, now.timestamp_millis());
        }
        if let (Some(mode), Some(c)) = (&mut self.admin, &mut self.collector) {
            let lives = |pid: u32| {
                sample
                    .as_ref()
                    .is_ok_and(|s| s.processes.contains_key(&pid))
            };
            let alive: Option<&dyn Fn(u32) -> bool> = sample.is_ok().then_some(&lives);
            sweep.admin = mode.look(admin, c, self.start.elapsed(), alive);
        }
        if let Some(c) = &mut self.collector {
            let found = c.tick(sample.as_ref().ok());
            if let Some(store) = &mut self.instances {
                let at = crate::clock::seconds(now);
                let _ = crate::observe::store(c, &found, store, &at);
            }
            if !found.is_empty() {
                let home = crate::agents::registry::home();
                let _ = crate::agents::registry::Book::change(&home, |book| {
                    crate::observe::record(book, &found)
                });
            }
        }
        (sweep.recorded, sweep.live) = match (&self.instances, &self.collector) {
            (Some(store), Some(c)) if !self.swept => {
                self.swept = sample.is_ok();
                let known: Vec<_> = c.instances().iter().map(|i| i.pid).collect();
                first_rows(self.view && self.swept, &known, store)?
            }
            _ => self.rows()?,
        };
        if let Ok(mut roots) = self.roots.lock() {
            *roots = sweep.live.iter().map(|r| r.pid).collect();
        }
        match sample {
            Ok(mut sample) => {
                mark_live(&mut sample, &sweep.live);
                sweep.agents = Some(self.reducer.reduce(sample));
            }
            Err(_) => self.reducer = crate::Reducer::default(),
        }
        Ok(sweep)
    }

    pub fn look(&mut self, size: (u16, u16), asked: Question) -> io::Result<Snapshot> {
        let now: Time = crate::clock::now();
        // Installed CLIs, at the start and every ten minutes.
        if scans(self.view && self.state.is_some(), crate::rights::held()) {
            self.scanner.poll(Instant::now(), false);
        }
        if let Some(limits) = &mut self.limits {
            limits.give(asked.found);
        }
        if asked.renew {
            self.scans.renew();
        }
        // A print has no later refresh to show a late answer.
        let print = size == (0, 0);
        let wait = if print { PRINT_WAIT } else { Duration::ZERO };
        let Sweep {
            recorded,
            mut live,
            agents,
            origins,
            commands,
            hz,
            mut alone,
            admin,
        } = self.sweep(now, asked.admin)?;
        if let Some(frame) = &agents {
            self.watch.observe(frame, now);
            self.load.observe(frame, now);
        }
        let mut ages = self.watch.ages(now);
        let mut sessions = hosted::Sessions::default();
        // A replayed snapshot's starts are not times, nor its pids these.
        if let (Some(readers), Some(frame)) = (&mut self.readers, &agents) {
            let began = hosted::began(frame, hz);
            let clis = hosted::clis(&live, frame, &began, &origins);
            sessions = readers.read(frame, &began, &clis, &commands, now, wait);
            hosted::enrich(&mut live, &began, &sessions);
            let old = |t: Time| (now - t).num_seconds().max(0);
            ages.extend(began.iter().map(|(&pid, &t)| (pid, old(t))));
        }
        for z in &mut alone {
            let age = z.members.first().and_then(|p| ages.get(&p.pid));
            if let Some(age) = age {
                z.start = (now.timestamp_millis() - age * 1000).max(0) as u64;
            }
        }
        let state = self.state.as_deref();
        // The state folder of the machine's own processes.
        let own = state.filter(|_| self.replay.is_none());
        let stamp = state.map(crate::ledger::source::events_stamp);
        let events = self
            .events
            .get(stamp.unwrap_or_default(), String::new(), || match state {
                Some(dir) => feed::Events::read(dir),
                None => feed::Events::default(),
            });
        // The tables follow the log from where they stopped, on a thread.
        if let Some(dir) = own {
            crate::ledger::own::catch_up_in_background(dir);
        }
        let mut reported = feed::collect(events, &live);
        let hosted = events.hosted();
        for task in hosted.values().flatten() {
            if !reported.contains_key(task)
                && let Some(r) = events.reported(task)
            {
                reported.insert(task.clone(), r);
            }
        }
        let local = self.limits.as_mut().map(|l| l.poll(Instant::now(), wait));
        let local = local.unwrap_or_default();
        let readings = state.map(|d| self.readings.at(d, now, &local));
        let (mut zombies, living) = self.scans.poll(Instant::now(), wait);
        zombies.extend(alone);
        // New records are checked as they come, on a thread; a print waits.
        let status = own.and_then(|dir| match print {
            true => Some(Arc::new(crate::chain::status(dir))),
            false => crate::chain::seen(dir),
        });
        // Only the panels and the open page show who writes to it.
        let ledger = own.filter(|_| self.panels || asked.ledger);
        let ledger = ledger.map(|dir| self.ledger.poll(dir));
        let pauses = own.and_then(|dir| crate::run::pause::snapshot(dir).ok());
        let pauses = pauses.unwrap_or_default();
        zombies.retain(|z| !pauses.runs.iter().any(|r| r.paused && r.id == z.run));
        let (strikes, unread) = strikes(state);
        let outcomes = self
            .ends
            .read(state, own::facts, || events.facts().clone(), &strikes);
        let (chained, sealed) = status.as_deref().map(writers::state).unwrap_or_default();
        let mut next = Snapshot {
            past: RefCell::new(self.pasts[0].clone()),
            pauses,
            chain: status
                .as_ref()
                .and_then(|s| s.warning())
                .or_else(|| unread.clone()),
            unread,
            chained,
            sealed,
            ledger: ledger.unwrap_or_default(),
            outcomes,
            strikes: strikes.unwrap_or_default(),
            zombies,
            living,
            sessions,
            origins,
            agents,
            recorded,
            live,
            reported,
            idle: self.watch.idle(now),
            ages,
            hosted,
            load: self.load.by_pid(),
            now,
            events: self
                .collector
                .as_ref()
                .map(crate::observe::Collector::status),
            readings: readings.unwrap_or_default(),
            admin,
            ..Snapshot::unread(size)
        };
        if self.replay.is_none() {
            let pids: Vec<_> = jobs::all(&next).iter().filter_map(|j| j.pid()).collect();
            next.standing = acts::standing(&pids);
            for (pid, _) in state.map(slow::processes).unwrap_or_default() {
                if let Some(is) = next.standing.get_mut(&pid) {
                    is.slow = true;
                }
            }
        }
        // Made here, so that no key waits for it. The one before is freed
        // with the next look: that takes long, too, and the view has it yet.
        let past = next.past();
        if !Arc::ptr_eq(&past, &self.pasts[0]) {
            self.pasts = [past, self.pasts[0].clone()];
        }
        let jobs = jobs::all(&next);
        let changes = self.diffs.poll(Instant::now(), &jobs, wait * 5);
        next.run_lines = runs::lines(&jobs, |tree| changes.get(&runs::repository(tree))?.clone());
        Ok(next)
    }
}

/// Two snapshots give CPU use for sessions outside the run wrappers.
pub(crate) fn pause_frame() -> io::Result<crate::Frame> {
    let mut reducer = crate::Reducer::default();
    let start = Instant::now();
    reducer.reduce(sample_agents(start.elapsed())?);
    std::thread::sleep(Duration::from_millis(150));
    Ok(reducer.reduce(sample_agents(start.elapsed())?))
}

/// The `aeon-dispatch` node, or None when liminal-net cannot start (said
/// once on stderr's behalf by the status line staying without it).
fn dispatch_server(
    root: &std::path::Path,
    roots: Arc<Mutex<Vec<u32>>>,
) -> Option<crate::discover::dispatch::Server> {
    use crate::discover::dispatch as d;
    let (r1, r2, r3, r4) = (
        root.to_owned(),
        root.to_owned(),
        root.to_owned(),
        root.to_owned(),
    );
    let inside = move |pid: u32| {
        let runs = roots.lock().map(|r| r.clone()).unwrap_or_default();
        // A sender whose ancestry cannot be read is treated as inside.
        let Ok(sample) = sample_agents(Duration::ZERO) else {
            return true;
        };
        if !sample.processes.contains_key(&pid) {
            return true;
        }
        d::descends(
            pid,
            |p| sample.processes.get(&p).and_then(|s| s.parent),
            &runs,
        )
    };
    d::Server::from_env(d::Dispatcher {
        audit: d::audit_file(root),
        inside: Box::new(inside),
        installed: Box::new(move || crate::discover::load(&r1)),
        brief: Box::new(move |b| d::brief_in(&r3, b)),
        base: Box::new(move |b| d::base_in(&r4, b)),
        start: Box::new(move |req, cli| d::start_run(&r2, req, cli)),
    })
    .ok()
}
