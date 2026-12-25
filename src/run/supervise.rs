// SPDX-License-Identifier: BSD-3-Clause
//! `aeon runs`, `watch`, `stop` and `signal`. Only the `aeon run` that carries
//! a run signals its processes; it is asked through its object or a file.
use super::condition::{self, Machine, clock};
use super::evaluate::{self, Notes, Tail};
use super::log;
use super::policy::{Policy, Quotas};
use super::watchdog::{self, ProcessTree};
use crate::signals::{Outcome, Signal, Signals};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[derive(Debug)]
pub enum Command {
    Runs,
    Watch,
    Stop(String),
    /// A control signal to a run: TERM, INT and HUP stop it (object and
    /// stop file); the others go to its object only.
    Signal(String, Signal),
}

impl Command {
    /// [`Self::execute`] at a shell: a stop that takes its time says why.
    pub fn execute_at_shell(&self, root: &Path, config: Option<&Path>) -> io::Result<()> {
        self.execute_telling(root, config, || {
            eprintln!(
                "Aeon: asked to end; what still runs after {} s is ended by force",
                super::GRACE.as_secs()
            )
        })
    }

    pub fn execute(&self, root: &Path, config: Option<&Path>) -> io::Result<()> {
        self.execute_telling(root, config, || ())
    }

    fn execute_telling(
        &self,
        root: &Path,
        config: Option<&Path>,
        tell: impl Fn(),
    ) -> io::Result<()> {
        let state = crate::store::default_root();
        match self {
            Self::Runs => runs(root, &state, config, io::stdout().lock()),
            Self::Watch => watch(root, &state, config),
            Self::Stop(id) => signal_run(root, id, Signal::TERM, tell).map(|_| ()),
            Self::Signal(id, signal) => {
                if let Some(answer) = signal_run(root, id, *signal, tell)? {
                    crate::print(&mut io::stdout().lock(), &format!("{id}: {answer}\n"))?;
                }
                Ok(())
            }
        }
    }
}

/// The signals `aeon signal` sends, by name (`SIG` optional).
pub fn control_signal(name: &str) -> Option<Signal> {
    crate::signals::by_name(name).filter(|s| super::control::accepted(*s))
}

/// Where `aeon stop` finds a run when no folder was given: the one the
/// event log of `state` names for it, else `root`.
pub fn stop_root(state: &Path, id: &str, root: PathBuf) -> PathBuf {
    condition::folder(state, id).unwrap_or(root)
}

/// A single positional run ID accepted by `aeon stop`.
pub fn valid_stop_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && !id.starts_with("--") && !id.chars().any(char::is_control)
}

/// `aeon runs --json`: the runs under `root` with their condition, then
/// the runs elsewhere that the event log of `state` says are in one.
pub fn runs(root: &Path, state: &Path, config: Option<&Path>, out: impl Write) -> io::Result<()> {
    runs_on(root, state, config, condition::machine().ok().as_ref(), out)
}

pub(crate) fn runs_on(
    root: &Path,
    state: &Path,
    config: Option<&Path>,
    machine: Option<&Machine>,
    mut out: impl Write,
) -> io::Result<()> {
    let p = config.map(Policy::load).transpose()?.unwrap_or_default();
    let (mut quotas, mut notes) = (Quotas::default(), Notes::default());
    if p.quota_cap_points.is_some() {
        quotas.refresh(state)?;
    }
    let now = clock();
    let dirs = evaluate::log_dirs(root, &mut notes)?;
    let rows = evaluate::rows(dirs, state, machine, &mut notes, |dir| {
        let mut tail = Tail::default();
        tail.read(dir, &p)?;
        let row = tail.row(dir, &p, &quotas, now)?;
        // Nothing is written outside the folder that was asked about.
        if let Some(row) = row.as_ref().filter(|_| dir.starts_with(root))
            && let Err(e) = tail.record(dir, row)
        {
            eprintln!("Aeon: {}: {e}", dir.display());
        }
        Ok(row)
    })?;
    crate::canonical::to_writer(&mut out, &rows)?;
    writeln!(out)
}

fn watch(root: &Path, state: &Path, config: Option<&Path>) -> io::Result<()> {
    let p = config.map(Policy::load).transpose()?.unwrap_or_default();
    let (mut quotas, mut notes) = (Quotas::default(), Notes::default());
    let mut tails = BTreeMap::<PathBuf, Tail>::new();
    let mut out = io::stdout();
    let mut first = true;
    loop {
        let dirs = evaluate::log_dirs(root, &mut notes)?;
        if p.quota_cap_points.is_some() {
            quotas.refresh(state)?;
        }
        tails.retain(|dir, _| dirs.contains(dir));
        for dir in dirs {
            let tail = tails.entry(dir.clone()).or_default();
            if let Err(e) = tail.watch(&dir, &p, &quotas, clock(), !first, &mut out) {
                // Nobody reads it any more.
                if e.kind() == io::ErrorKind::BrokenPipe {
                    return Err(e);
                }
                notes.say(&dir, &e);
            }
        }
        first = false;
        out.flush()?;
        std::thread::sleep(Duration::from_millis(200));
    }
}

pub(super) fn generation() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64
}
pub(super) fn request_path(dir: &Path, control: u64) -> PathBuf {
    dir.join(format!(".aeon-stop-{control}"))
}

fn caller(pid: u32) -> String {
    format!("aeon stop (pid {pid})")
}

// Publish a complete marker without replacing another caller's request.
fn publish(path: &Path) -> io::Result<bool> {
    let temp = path.with_extension(format!("{}.{}", std::process::id(), generation()));
    let mut file = File::create_new(&temp)?;
    let result = file
        .write_all(&std::process::id().to_le_bytes())
        .and_then(|_| fs::hard_link(&temp, path));
    drop(file);
    fs::remove_file(temp)?;
    match result {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

/// Who asked the run with this control to stop.
pub(super) fn stop_requester(dir: &Path, control: u64) -> Option<String> {
    requester(&request_path(dir, control))
}

pub(super) fn requester(path: &Path) -> Option<String> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    if meta.len() == 0 {
        return Some("aeon stop".into()); // a client that names no process
    }
    if meta.len() != 4 {
        return None;
    }
    let mut bytes = [0; 4];
    File::open(path).ok()?.read_exact(&mut bytes).ok()?;
    Some(caller(u32::from_le_bytes(bytes)))
}

// Observe the actual escalation, independent of elapsed time and exit code.
struct Tracked<'a, T> {
    tree: &'a mut T,
    forced: bool,
}
impl<T: ProcessTree> ProcessTree for Tracked<'_, T> {
    fn graceful(&mut self) {
        self.tree.graceful()
    }
    fn done(&mut self) -> io::Result<bool> {
        self.tree.done()
    }
    fn force(&mut self) -> io::Result<()> {
        self.tree.force()?;
        self.forced = true;
        Ok(())
    }
    fn grace(&self) -> Duration {
        self.tree.grace()
    }
}

pub(super) fn shutdown(
    tree: &mut impl ProcessTree,
    actions: &mut log::ActionLog,
    by: Option<&str>,
    elapsed: impl FnMut() -> Duration,
    pause: impl FnMut(),
) -> io::Result<bool> {
    let ended = by.is_some() && tree.done()?;
    let mut tracked = Tracked {
        tree,
        forced: false,
    };
    if !ended {
        watchdog::stop(&mut tracked, elapsed, pause)?;
    }
    if let Some(by) = by {
        let outcome = if ended {
            "already_ended"
        } else if tracked.forced {
            "forced_after_grace"
        } else {
            "graceful"
        };
        write_stop(actions, by, outcome)?;
    }
    Ok(!ended)
}

/// The answer to the one who asked for the stop.
pub(super) fn write_stop(actions: &mut log::ActionLog, by: &str, outcome: &str) -> io::Result<()> {
    actions.line(
        "stop",
        &log::join_fields(&[
            log::field_str("requested_by", by),
            log::field_str("outcome", outcome),
        ]),
    )
}

fn ended(dir: &Path, tail: &Tail) -> io::Result<()> {
    let outcome = tail.run.stop.as_ref().map(|(_, outcome)| outcome.as_str());
    if outcome != Some("already_ended") {
        if outcome.is_some() && tail.run.stopped() {
            return Ok(());
        }
        let mut file = File::options()
            .append(true)
            .open(dir.join("actions.jsonl"))?;
        if !tail.follow.at_end(file.metadata()?.len()) {
            return Err(io::Error::other("log changed or incomplete"));
        }
        let event = json!({"schema":1,"type":"stop","run_id":tail.run.id,
            "ts":log::timestamp(SystemTime::now()),"requested_by":caller(std::process::id()),
            "outcome":"already_ended"});
        file.write_all(format!("{event}\n").as_bytes())?;
    }
    Err(io::Error::other("run already ended"))
}

/// Sends `signal` to the run's object `aeon-run-<control>`.
fn send_control(client: Option<Signals>, control: u64, signal: Signal, request: String) -> Outcome {
    let Some(client) = client else {
        return Outcome::NoSuchTarget;
    };
    let to = crate::signals::SignalTarget::Object(super::control::object_name(control));
    // One request id for every try: the run drops a repeat.
    let options = liminal_net::signals::SendOptions {
        id: Some(request),
        value: None,
    };
    client.send_with(&to, signal, &options)
}

/// The run's answer in words; an error when it did not do it.
fn in_words(answer: String) -> io::Result<String> {
    match answer.as_str() {
        "paused" | "already_paused" | "resumed" | "not_paused" => Ok(answer.replace('_', " ")),
        _ => Err(io::Error::other(answer)),
    }
}

/// How often a stop looks whether the run ended.
const STOP_LOOK: Duration = Duration::from_millis(50);

/// How long it waits: its `aeon run` ends the tree by force after
/// [`super::GRACE`], and an agent on Windows seldom ends before.
const STOP_WAIT: Duration = super::GRACE.saturating_add(Duration::from_secs(5));

/// The run's answer to a pause or a resume; None for the other signals.
fn stop_run(
    id: &str,
    signal: Signal,
    client: impl FnOnce() -> Option<Signals>,
    tails: &mut BTreeMap<PathBuf, Tail>,
    mut pause: impl FnMut(),
) -> io::Result<Option<String>> {
    // An archived run may share an ID with the current run.
    let live = tails.values().any(|t| t.run.duration.is_none());
    let mut matching = tails
        .iter_mut()
        .filter(|(_, t)| !live || t.run.duration.is_none());
    let (dir, tail) = matching
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown run ID"))?;
    if matching.next().is_some() {
        return Err(io::Error::other("ambiguous run ID"));
    }
    if tail.run.duration.is_some() {
        return ended(dir, tail).map(|_| None);
    }
    let control = tail.run.control;
    if control == 0 {
        return Err(io::Error::other("wrapper lacks stop support"));
    }
    let request = liminal_net::signals::SendOptions::new_id();
    if !super::control::is_stop_verb(signal) {
        // No file fallback exists for pause, checkpoint or kill.
        return match send_control(client(), control, signal, request.clone()) {
            Outcome::Delivered(_) if matches!(signal.number(), 18..=20) => {
                for _ in 0..100 {
                    pause();
                    tail.read(dir, &Policy::default())?;
                    if tail.run.control != control || tail.run.duration.is_some() {
                        return Err(io::Error::other("run already ended"));
                    }
                    if let Some(answer) = tail.run.answers.remove(&request) {
                        return in_words(answer).map(Some);
                    }
                }
                Err(io::Error::other("its `aeon run` does not answer"))
            }
            Outcome::Delivered(_) => Ok(None),
            Outcome::NoSuchTarget => Err(io::Error::other(
                "this wrapper has no signal support (only TERM, INT and HUP work, by the stop file)",
            )),
            Outcome::Refused(why) => Err(io::Error::other(why)),
        };
    }
    // Both paths: the wrapper ORs its stop sources, so this is idempotent.
    let _ = send_control(client(), control, signal, request);
    // Concurrent callers share the wrapper's single acknowledgement.
    let marker = request_path(dir, control);
    let owned = tail.run.stop.is_none() && publish(&marker)?;
    let mut waits = STOP_WAIT.as_millis() / STOP_LOOK.as_millis();
    let result = loop {
        pause();
        waits -= 1;
        if let Err(err) = tail.read(dir, &Policy::default()) {
            break Err(err);
        }
        if tail.run.control != control || tail.run.id != id {
            break Err(io::Error::other("log replaced"));
        }
        if tail.run.duration.is_some() {
            break ended(dir, tail);
        }
        if waits == 0 {
            break Err(io::Error::other("stop not acknowledged"));
        }
    };
    if owned {
        fs::remove_file(marker)?;
    }
    result.map(|_| None)
}

/// The logs of the run `id` below `root`. One whose first row names another
/// run is not read on. What cannot be read matters only when the run is not
/// found.
fn logs_of(root: &Path, id: &str) -> io::Result<BTreeMap<PathBuf, Tail>> {
    let p = Policy::default();
    let mut trouble = None;
    let mut unread = |dir: &Path, e: io::Error| trouble = Some(format!("{}: {e}", dir.display()));
    let mut tails = BTreeMap::new();
    let dirs = evaluate::dirs_with(root, evaluate::LOG, |dir, e| {
        unread(dir, e);
        Ok(())
    })?;
    for dir in dirs {
        let mut tail = Tail::default();
        let first = tail.open(&dir).and_then(|mut log| tail.next(&mut log, &p));
        match first {
            Ok(Some(_)) if tail.run.id == id => {
                tail.read(&dir, &p)?;
                tails.insert(dir, tail);
            }
            Ok(_) => {}
            Err(e) => unread(&dir, e),
        }
    }
    match trouble.filter(|_| tails.is_empty()) {
        Some(why) => Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("unknown run ID, or one whose log cannot be read ({why})"),
        )),
        None => Ok(tails),
    }
}

/// Send `signal` to the run `id` that logs below `root`, and wait for its
/// answer in words. `tell` is called once when a stop has waited for two
/// seconds.
pub(crate) fn signal_run(
    root: &Path,
    id: &str,
    signal: Signal,
    tell: impl Fn(),
) -> io::Result<Option<String>> {
    let mut tails = logs_of(root, id)?;
    let asleep = tails.values().any(|t| t.run.asleep());
    if signal == Signal::TERM {
        // Its `aeon run` cannot stop it any more. What a sleeping run left
        // behind is ended too, and its run is closed below.
        let left = stop_left(&tails, &mut condition::Os::default())?;
        if left.is_some() && !asleep {
            return Ok(None);
        }
    }
    // A run that sleeps has no `aeon run` to ask, unless one wakes it now.
    if asleep {
        let state = crate::store::default_root();
        let sleeps = super::hibernate::sleeps(&state, id);
        if !sleeps {
            return Err(io::Error::other(format!(
                "the log of run {id} says that it sleeps, but the state folder does not list it"
            )));
        }
        if !super::control::is_stop_verb(signal) {
            return Err(io::Error::other(format!(
                "run {id} sleeps: `aeon wake {id}` lets it go on, `aeon stop {id}` closes it"
            )));
        }
        let by = caller(std::process::id());
        if let Some(said) = super::hibernate::stop(&state, id, &by)? {
            eprintln!("Aeon: {said}");
            return Ok(None);
        }
    }
    refuse_lost(id, &tails, &condition::machine()?)?;
    let client = || crate::signals::client().ok();
    let mut looks = 0;
    stop_run(id, signal, client, &mut tails, || {
        looks += 1;
        if looks == 40 {
            tell();
        }
        std::thread::sleep(STOP_LOOK)
    })
}

/// End what is left of the run when its `aeon run` is gone; None when that is
/// not its condition.
fn stop_left(
    tails: &BTreeMap<PathBuf, Tail>,
    hands: &mut impl condition::Hands,
) -> io::Result<Option<usize>> {
    let by = caller(std::process::id());
    let mut done = None;
    // An archived run may share its ID; only one with processes is ended.
    for dir in tails.keys() {
        let ended = condition::end_tree(dir, hands, &by)?;
        done = done.or(ended);
    }
    Ok(done)
}

/// An error when nothing carries the run `id` any more, so that no one waits
/// for an answer. One of its ID that has no end and may live says nothing.
fn refuse_lost(id: &str, tails: &BTreeMap<PathBuf, Tail>, m: &Machine) -> io::Result<()> {
    let mut why = None;
    for (dir, _) in tails.iter().filter(|(_, t)| t.run.duration.is_none()) {
        match condition::lost(dir, m)? {
            Some(w) => why = Some(w),
            None => return Ok(()),
        }
    }
    match why {
        Some(why) => Err(io::Error::other(format!(
            "nothing of run {id} is running any more ({why})"
        ))),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::{GRACE, watchdog};
    use crate::signals::Signal;
    use std::cell::Cell;

    struct Tree {
        honours: bool,
        calls: Vec<&'static str>,
    }

    impl watchdog::ProcessTree for Tree {
        fn graceful(&mut self) {
            self.calls.push("graceful");
        }
        fn done(&mut self) -> io::Result<bool> {
            Ok(self.honours && !self.calls.is_empty())
        }
        fn force(&mut self) -> io::Result<()> {
            self.calls.push("forced");
            Ok(())
        }
    }

    fn assert_record(dir: &Path, outcome: &str) {
        let by = caller(std::process::id());
        let log = fs::read_to_string(dir.join("actions.jsonl")).unwrap();
        let event = log
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .find(|e| e["type"] == "stop")
            .unwrap();
        assert_eq!(event["requested_by"], by);
        assert_eq!(event["outcome"], outcome);
        let policy = dir.join("policy.json");
        fs::write(&policy, r#"{"idle_minutes":1}"#).unwrap();
        let mut output = vec![];
        runs_on(dir, dir, Some(&policy), None, &mut output).unwrap();
        let rows: serde_json::Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(rows[0]["requested_by"], by);
        assert_eq!(rows[0]["stop_outcome"], outcome);
        let stopped = outcome != "already_ended";
        assert_eq!(rows[0]["state"] == "stopped", stopped);
        let flags: &[&str] = if stopped { &["stopped"] } else { &[] };
        assert_eq!(rows[0]["flags"], json!(flags));
    }

    fn check_stop(honours: bool) {
        let dir = crate::scratch::test_dir(&format!("stop-{honours}"));
        let path = dir.join("actions.jsonl");
        let mut actions = log::ActionLog::create(&path, "r").unwrap();
        actions
            .line("start", &log::field_u64("control", 42))
            .unwrap();
        let mut tail = Tail::default();
        tail.read(&dir, &Policy::default()).unwrap();
        let mut tails = BTreeMap::from([(dir.clone(), tail)]);
        let mut tree = Tree {
            honours,
            calls: vec![],
        };
        let clock = Cell::new(Duration::ZERO);
        // Advance the owning wrapper synchronously while the client waits.
        // No run object (an old wrapper): the stop goes by the marker.
        let scratch = crate::signals::testing::Scratch::new();
        stop_run(
            "r",
            Signal::TERM,
            || Some(scratch.client()),
            &mut tails,
            || {
                assert!(request_path(&dir, 42).is_file());
                let by = requester(&request_path(&dir, 42)).unwrap();
                actions.stopped = shutdown(
                    &mut tree,
                    &mut actions,
                    Some(&by),
                    || clock.get(),
                    || clock.set(clock.get() + Duration::from_millis(50)),
                )
                .unwrap();
                actions.close_with(120000).unwrap();
            },
        )
        .unwrap();
        drop(actions);
        assert!(!request_path(&dir, 42).exists());
        if honours {
            assert_eq!(tree.calls, ["graceful"]);
            assert_eq!(clock.get(), Duration::ZERO);
        } else {
            assert_eq!(tree.calls, ["graceful", "forced"]);
            assert_eq!(clock.get(), GRACE);
        }
        let before = fs::read_to_string(&path).unwrap();
        assert_record(
            &dir,
            if honours {
                "graceful"
            } else {
                "forced_after_grace"
            },
        );
        assert_eq!(before.matches(r#""type":"stop""#).count(), 1);
        Command::Stop("r".into()).execute(&dir, None).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), before);
        fs::remove_dir_all(dir).unwrap();
    }

    /// A run reads the marker of its own control only, and the sender is
    /// named when the marker holds a process ID.
    #[test]
    fn a_stop_marker_names_its_sender() {
        let dir = crate::scratch::test_dir("marker");
        assert_eq!(stop_requester(&dir, 42), None);
        File::create(request_path(&dir, 42)).unwrap();
        assert_eq!(stop_requester(&dir, 42).as_deref(), Some("aeon stop"));
        // Another control's marker is not ours.
        assert_eq!(stop_requester(&dir, 43), None);
        assert!(publish(&request_path(&dir, 43)).unwrap());
        let by = stop_requester(&dir, 43).unwrap();
        assert!(by.starts_with("aeon stop (pid "), "{by}");
        fs::remove_dir_all(dir).unwrap();
    }

    fn live_run(
        name: &str,
    ) -> (
        crate::scratch::Scratch,
        log::ActionLog,
        BTreeMap<PathBuf, Tail>,
    ) {
        let dir = crate::scratch::test_dir(name);
        let mut actions = log::ActionLog::create(&dir.join("actions.jsonl"), "r").unwrap();
        actions
            .line("start", &log::field_u64("control", 42))
            .unwrap();
        let mut tail = Tail::default();
        tail.read(&dir, &Policy::default()).unwrap();
        let tails = BTreeMap::from([(dir.clone(), tail)]);
        (dir, actions, tails)
    }

    /// Without a run object (an old wrapper) a control signal other
    /// than a stop fails clearly and writes no marker.
    #[test]
    fn a_control_signal_needs_the_run_object() {
        let (dir, actions, mut tails) = live_run("noobj");
        let scratch = crate::signals::testing::Scratch::new();
        for name in ["USR1", "TSTP", "CONT", "QUIT", "KILL", "USR2"] {
            let s = crate::signals::by_name(name).unwrap();
            let err = stop_run(
                "r",
                s,
                || Some(scratch.client()),
                &mut tails,
                || panic!("no wait"),
            )
            .unwrap_err();
            assert!(
                err.to_string().contains("no signal support"),
                "{name}: {err}"
            );
        }
        assert!(!request_path(&dir, 42).exists());
        drop(actions);
        fs::remove_dir_all(dir).unwrap();
    }

    /// `aeon signal RUN SIG` reaches the run's object `aeon-run-<control>`.
    #[test]
    fn a_control_signal_goes_to_the_run_object() {
        let (dir, actions, mut tails) = live_run("obj");
        let scratch = crate::signals::testing::Scratch::new();
        let (tx, rx) = std::sync::mpsc::channel();
        let _object = crate::signals::Listener::object(
            scratch.client(),
            &super::super::control::object_name(42),
            |_| Ok(()),
            move |f| {
                let _ = tx.send(f);
            },
        )
        .unwrap();
        stop_run(
            "r",
            Signal::USR1,
            || Some(scratch.client()),
            &mut tails,
            || panic!("no wait"),
        )
        .unwrap();
        let fire = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(fire.signal, Signal::USR1);
        assert_eq!(fire.sender, std::process::id());
        assert!(
            fire.id.as_deref().is_some_and(|id| !id.is_empty()),
            "a request id"
        );
        let req =
            super::super::control::Request::from_fire(&fire, super::super::control::Via::Object);
        assert_eq!(req.id, fire.id, "the run keeps the request id");
        assert!(!request_path(&dir, 42).exists());
        drop(actions);
        fs::remove_dir_all(dir).unwrap();
    }

    /// The one who asked gets the run's answer to this request, not one that
    /// another got.
    #[test]
    fn a_pause_gets_its_own_answer_back() {
        let (dir, mut actions, mut tails) = live_run("own-answer");
        let scratch = crate::signals::testing::Scratch::new();
        let (tx, rx) = std::sync::mpsc::channel();
        let object = super::super::control::object_name(42);
        let hear = move |fire| drop(tx.send(fire));
        let _object =
            crate::signals::Listener::object(scratch.client(), &object, |_| Ok(()), hear).unwrap();
        let wait = Duration::from_secs(10);
        let mut ask = |outcome: &str| {
            let look = || {
                if let Ok(fire) = rx.recv_timeout(wait) {
                    let mine = log::field_str("id", fire.id.as_deref().unwrap());
                    for (id, outcome) in [
                        (log::field_str("id", "other"), "not_paused"),
                        (mine, outcome),
                    ] {
                        let outcome = log::field_str("outcome", outcome);
                        actions
                            .line("signal", &log::join_fields(&[id, outcome]))
                            .unwrap();
                    }
                }
            };
            let client = || Some(scratch.client());
            stop_run("r", Signal::STOP, client, &mut tails, look)
        };
        assert_eq!(
            ask("already_paused").unwrap().as_deref(),
            Some("already paused")
        );
        let why = ask("refused: stopping").unwrap_err().to_string();
        assert_eq!(why, "refused: stopping");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn completed_tree_is_not_signalled_when_request_races_exit() {
        let dir = crate::scratch::test_dir("race");
        let mut actions = log::ActionLog::create(&dir.join("actions.jsonl"), "r").unwrap();
        actions
            .line("start", &log::field_u64("control", 42))
            .unwrap();
        let mut tail = Tail::default();
        tail.read(&dir, &Policy::default()).unwrap();
        let mut tails = BTreeMap::from([(dir.clone(), tail)]);
        let mut tree = Tree {
            honours: true,
            calls: vec!["exited"],
        };
        let err = stop_run(
            "r",
            Signal::TERM,
            || None,
            &mut tails,
            || {
                let path = request_path(&dir, 42);
                assert!(!publish(&path).unwrap());
                let by = requester(&path).unwrap();
                actions.stopped = shutdown(
                    &mut tree,
                    &mut actions,
                    Some(&by),
                    || Duration::ZERO,
                    || panic!("unexpected wait"),
                )
                .unwrap();
                actions.close_with(100).unwrap();
            },
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "run already ended");
        assert_eq!(tree.calls, ["exited"]);
        drop(actions);
        assert_record(&dir, "already_ended");
        assert_eq!(
            fs::read_to_string(dir.join("actions.jsonl"))
                .unwrap()
                .matches(r#""type":"stop""#)
                .count(),
            1
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn graceful_stop_is_idempotent() {
        check_stop(true);
    }

    #[test]
    fn ignored_stop_forces_after_grace_once() {
        check_stop(false);
    }

    /// A run whose `aeon run` was killed has no end in its log: a stop says
    /// that nothing of it runs, and does not wait for an answer.
    #[test]
    fn a_stop_of_a_lost_run_says_that_nothing_of_it_runs() {
        use crate::run::condition::{Machine, Proc};
        let root = crate::scratch::test_dir("lost");
        let write = |dir: &str, pid: u32| {
            let start = json!({"schema":1,"type":"start","run_id":"r","control":42,
                "ts":"2026-12-21T12:00:00.000Z","boot":"b","wrapper":{"pid":pid,"started":5}});
            fs::create_dir_all(root.join(dir)).unwrap();
            fs::write(root.join(dir).join("actions.jsonl"), format!("{start}\n")).unwrap();
        };
        let tails = |id: &str| logs_of(&root, id).unwrap();
        let began = log::millis("2026-12-21T12:00:00.000Z").unwrap();
        let mut machine = Machine {
            now: began + 5 * 60_000,
            boot: began - 60_000,
            id: "b".into(),
            own: 1,
            procs: BTreeMap::new(),
        };
        write("a", 100);
        let e = refuse_lost("r", &tails("r"), &machine).unwrap_err();
        assert!(
            e.to_string()
                .starts_with("nothing of run r is running any more ("),
            "{e}"
        );
        assert!(refuse_lost("other", &tails("other"), &machine).is_ok());
        // Another start of the same ID that lives is the one to stop.
        write("b", 200);
        let alive = Proc {
            parent: 1,
            start: 5,
            began,
            name: "aeon".into(),
            bytes: 0,
            wrapper: true,
            stopped: false,
        };
        machine.procs.insert(200, alive);
        assert!(refuse_lost("r", &tails("r"), &machine).is_ok());
        machine.procs.clear();
        assert!(refuse_lost("r", &tails("r"), &machine).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    /// The command itself, on this machine: the run is of 2001.
    #[test]
    fn the_stop_and_signal_commands_refuse_a_lost_run() {
        let root = crate::scratch::test_dir("lost-command");
        let start = json!({"schema":1,"type":"start","run_id":"r","control":42,
            "ts":"2001-01-01T00:00:00.000Z"});
        let log = root.join("actions.jsonl");
        fs::write(&log, format!("{start}\n")).unwrap();
        for command in [
            Command::Stop("r".into()),
            Command::Signal("r".into(), Signal::TERM),
        ] {
            let e = command.execute(&root, None).unwrap_err().to_string();
            assert!(e.contains("is running any more"), "{e}");
        }
        // Nothing was asked and the log is as it was.
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        assert_eq!(fs::read_to_string(&log).unwrap(), format!("{start}\n"));
        fs::remove_dir_all(root).unwrap();
    }

    /// `aeon run` waits for a pause and has no command yet; the stop ends the
    /// wait, and the log has an end.
    #[test]
    fn a_run_that_waits_for_a_pause_can_be_stopped() {
        use crate::run::{Run, child::tests::req, inbox::Inbox, pause};
        let state = crate::scratch::test_dir("stop-waiting");
        pause::hold_all(&state);
        let dir = state.join("logs");
        let mut req = req(crate::run::Input::Null);
        req.log_dir.clone_from(&dir);
        let (mut hooks, mut evidence) = ((), |_: &mut serde_json::Value| {});
        let inbox = Inbox::new();
        let mut run =
            Run::open(&req, &mut hooks, &state, &state, &mut evidence, inbox, None).unwrap();
        let control = run.control;
        let mut ticket = pause::Ticket::new(&state, &req).unwrap();
        let client = |waits: std::sync::mpsc::Receiver<()>| {
            waits.recv().unwrap();
            let mut tail = Tail::default();
            tail.read(&dir, &Policy::default())?;
            assert_eq!(tail.run.state(0), "paused");
            let mut tails = BTreeMap::from([(dir.clone(), tail)]);
            let look = || std::thread::sleep(Duration::from_millis(5));
            stop_run("r", Signal::TERM, || None, &mut tails, look)
        };
        std::thread::scope(|s| {
            let (tx, rx) = std::sync::mpsc::channel();
            let client = s.spawn(move || client(rx));
            let mut looks = 0;
            let goes_on = ticket.before_start(
                control,
                &mut (),
                &mut run.actions,
                crate::run::condition::clock,
                || stop_requester(&dir, control).is_some(),
                || {
                    looks += 1;
                    assert!(looks < 2000, "not stopped");
                    let _ = tx.send(());
                    std::thread::sleep(Duration::from_millis(5));
                },
            );
            assert!(!goes_on.unwrap());
            assert!(run.never_started().unwrap().stopped);
            client.join().unwrap().unwrap();
        });
        assert_record(&dir, "graceful");
        assert_eq!(crate::run::record::load(&dir).unwrap()["cause"], "stopped");
        assert!(!request_path(&dir, control).exists());
    }

    /// An agent that does not end when asked is ended by force only after the
    /// grace; the stop waits for that instead of giving up before.
    #[test]
    fn a_stop_waits_until_the_tree_is_ended_by_force() {
        let looks = |from: Duration| from.as_millis() / STOP_LOOK.as_millis();
        for (ends, stopped) in [(looks(GRACE) + 10, true), (u128::MAX, false)] {
            let (dir, mut actions, mut tails) = live_run("grace");
            let mut looked = 0;
            let result = stop_run(
                "r",
                Signal::TERM,
                || None,
                &mut tails,
                || {
                    looked += 1;
                    if looked == ends {
                        actions.stopped = true;
                        actions
                            .line("stop", &log::field_str("outcome", "forced_after_grace"))
                            .unwrap();
                        actions.close_with(31_000).unwrap();
                    }
                },
            );
            match stopped {
                true => assert_eq!(result.unwrap(), None),
                false => assert_eq!(result.unwrap_err().to_string(), "stop not acknowledged"),
            }
            assert!(!request_path(&dir, 42).exists());
            drop(actions);
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn unknown_and_ended_runs_do_not_request_a_stop() {
        let dir = crate::scratch::test_dir("ended");
        let mut actions = log::ActionLog::create(&dir.join("actions.jsonl"), "r").unwrap();
        actions
            .line("start", &log::field_u64("control", 42))
            .unwrap();
        let stop = |id: &str| Command::Stop(id.into()).execute(&dir, None);
        assert_eq!(stop("unknown").unwrap_err().kind(), io::ErrorKind::NotFound);
        actions.close_with(100).unwrap();
        assert_eq!(stop("r").unwrap_err().to_string(), "run already ended");
        assert_record(&dir, "already_ended");
        assert!(!request_path(&dir, 42).exists());
        drop(actions);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_missing_run_log_folder_is_named() {
        let dir = crate::scratch::test_dir("no-runs");
        let root = dir.join("absent");
        for command in [Command::Runs, Command::Watch, Command::Stop("r1".into())] {
            let err = command.execute(&root, None).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::NotFound);
            let text = err.to_string();
            assert!(text.contains(root.to_str().unwrap()), "{text}");
            assert!(text.contains("--root"), "{text}");
            assert!(text.starts_with("no run logs here"), "{text}");
        }
    }
}
