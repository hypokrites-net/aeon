// SPDX-License-Identifier: BSD-3-Clause
//! Run control (T1483): what `aeon run` does with each signal it receives,
//! from the OS (Linux handlers), from its pid node or from its run object
//! `aeon-run-<control>` on liminal-net.
//!
//! Nothing is forwarded to the tree as it came. Each signal maps to one
//! control: stop (TERM, INT, HUP), dump then kill (QUIT), kill (KILL),
//! checkpoint (USR1), reload the limits (USR2), pause (STOP, TSTP) and resume
//! (CONT). Every other signal is recorded and ignored; CHLD, PIPE, TTIN and
//! TTOU are never even caught. Each received signal gets exactly one
//! `signal` row naming its sender and what came of it.
use crate::signals::Signal;
use serde_json::{Value, json};
use std::io;

/// What a signal asks of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// The graceful stop: a graceful signal to the tree, the grace, a kill.
    Stop,
    /// Dump the tree and the last output to the log, then kill at once.
    Quit,
    /// Kill the tree at once (the last resort).
    Kill,
    /// Write a status row now; the agent is not touched.
    Checkpoint,
    /// Reload the run's limits (watchdog) from the policy.
    Reload,
    /// Freeze the tree and stop the run's clocks.
    Pause,
    /// Thaw the tree and restart the clocks.
    Resume,
    /// Record and do nothing.
    Ignore,
}

impl Control {
    pub fn name(self) -> &'static str {
        match self {
            Control::Stop => "stop",
            Control::Quit => "dump_and_kill",
            Control::Kill => "kill",
            Control::Checkpoint => "checkpoint",
            Control::Reload => "reload",
            Control::Pause => "pause",
            Control::Resume => "resume",
            Control::Ignore => "ignore",
        }
    }
}

/// The per-signal table (study 3.1).
pub fn control(signal: Signal) -> Control {
    match signal.number() {
        1 | 2 | 15 => Control::Stop,
        3 => Control::Quit,
        9 => Control::Kill,
        10 => Control::Checkpoint,
        12 => Control::Reload,
        19 | 20 => Control::Pause,
        18 => Control::Resume,
        _ => Control::Ignore,
    }
}

/// What the run object accepts (by Linux number): every signal with a
/// control. The rest are refused with a reason.
pub const ACCEPTED: [i32; 10] = [1, 2, 3, 9, 10, 12, 15, 18, 19, 20];

pub fn accepted(signal: Signal) -> bool {
    ACCEPTED.contains(&signal.number())
}

/// TERM, INT and HUP: sent to the object and published as the stop marker.
pub fn is_stop_verb(signal: Signal) -> bool {
    control(signal) == Control::Stop
}

/// The liminal-net object a run registers: named after its control
/// generation, so a restarted wrapper has a new name.
pub fn object_name(control: u64) -> String {
    format!("aeon-run-{control}")
}

/// An A2A cancel request is served as TERM; the task ends canceled.
pub fn a2a_cancel() -> Signal {
    Signal::TERM
}

/// How a signal reached the wrapper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// The run object `aeon-run-<control>`.
    Object,
    /// The wrapper's pid node (the node network).
    Pid,
    /// An OS signal to the wrapper itself (Linux).
    Os,
}

impl Via {
    fn name(self) -> &'static str {
        match self {
            Via::Object => "object",
            Via::Pid => "pid",
            Via::Os => "os",
        }
    }
}

/// One received signal and who sent it, as far as known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub signal: Signal,
    pub via: Via,
    pub sender_pid: Option<u32>,
    pub sender_node: Option<String>,
    /// The sender's request id: a second request with one already handled
    /// is dropped (at-least-once delivery may repeat one).
    pub id: Option<String>,
    /// The value sent with the signal, if any.
    pub value: Option<i64>,
}

impl Request {
    pub fn from_fire(fire: &liminal_net::signals::Fire, via: Via) -> Request {
        Request {
            signal: fire.signal,
            via,
            sender_pid: Some(fire.sender),
            sender_node: Some(fire.sender_node.clone()),
            id: fire.id.clone(),
            value: fire.value,
        }
    }
}

/// The run object's check before a signal is queued: a sender inside the
/// run's own tree and a signal without a control are refused, and the
/// refusal reaches the sender (`Outcome::Refused`).
pub fn admit(signal: Signal, sender: u32, inside: impl Fn(u32) -> bool) -> Result<(), String> {
    if inside(sender) {
        Err(REFUSED_INSIDE.into())
    } else if !accepted(signal) {
        Err(REFUSED_UNACCEPTED.into())
    } else {
        Ok(())
    }
}

const REFUSED_INSIDE: &str = "refused: sender inside the run's tree";
const REFUSED_UNACCEPTED: &str = "refused: not accepted by a run";

/// How many request ids a run remembers to drop repeats.
const SEEN_IDS: usize = 1024;

/// What the wrapper does to its tree for a control.
pub trait Tree {
    /// Freeze every process; returns how.
    fn pause(&mut self) -> io::Result<&'static str>;
    /// Thaw every process; returns how.
    fn resume(&mut self) -> io::Result<&'static str>;
    /// Kill the tree at once.
    fn kill(&mut self) -> io::Result<()>;
}

/// What the run loop must do after a control was handled.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Effect {
    /// Start the graceful stop.
    pub stop: bool,
    /// The tree was killed by a control (QUIT or KILL).
    pub killed: bool,
    /// The dump fields are wanted in the row (QUIT).
    pub dump: bool,
    /// Write a status row (USR1).
    pub checkpoint: bool,
    /// Reload the limits (USR2).
    pub reload: bool,
    /// The run was paused (true) or resumed (false) by this signal.
    pub paused: Option<bool>,
    /// The pause just ended after this many ms (resume).
    pub resumed_after: Option<u64>,
}

/// The run's control state: paused or not, the paused time, stopping.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct State {
    paused_since: Option<u64>,
    paused_total: u64,
    stopping: bool,
    killed: bool,
    seen_ids: std::collections::VecDeque<String>,
}

impl State {
    pub fn paused(&self) -> bool {
        self.paused_since.is_some()
    }

    /// All the time spent paused, the current pause included.
    pub fn paused_ms(&self, now: u64) -> u64 {
        self.paused_total + self.paused_since.map_or(0, |at| now.saturating_sub(at))
    }

    /// A deadline `limit` ms after the start, moved out by every pause.
    pub fn deadline_reached(&self, limit: u64, now: u64) -> bool {
        !self.paused() && now >= limit.saturating_add(self.paused_ms(now))
    }

    /// A stop from elsewhere (the marker, a console event, a timeout): no
    /// more pauses, and a paused tree is thawed so it can act on its
    /// graceful signal. Returns the pause that ended, if any.
    pub fn thaw_for_stop(&mut self, tree: &mut dyn Tree, now: u64) -> Option<u64> {
        self.stopping = true;
        let at = self.paused_since?;
        let _ = tree.resume();
        self.paused_since = None;
        let d = now.saturating_sub(at);
        self.paused_total += d;
        Some(d)
    }

    /// Handles one request: decides, acts on the tree, and returns the
    /// effect and the row that records it (exactly one per request).
    /// `inside` tells whether a pid belongs to the run's own tree.
    pub fn handle(
        &mut self,
        req: &Request,
        tree: &mut dyn Tree,
        inside: impl Fn(u32) -> bool,
        now: u64,
    ) -> (Effect, Value) {
        let wanted = control(req.signal);
        let mut effect = Effect::default();
        let mut extra = serde_json::Map::new();
        let duplicate = req.id.as_ref().is_some_and(|id| self.seen_ids.contains(id));
        if !duplicate && let Some(id) = &req.id {
            if self.seen_ids.len() >= SEEN_IDS {
                self.seen_ids.pop_front();
            }
            self.seen_ids.push_back(id.clone());
        }
        let outcome: String = if duplicate {
            "duplicate".into()
        } else if req.sender_pid.is_some_and(&inside) {
            REFUSED_INSIDE.into()
        } else if !accepted(req.signal) {
            if req.via == Via::Os {
                "ignored".into()
            } else {
                REFUSED_UNACCEPTED.into()
            }
        } else if self.killed {
            "already_killed".into()
        } else {
            match wanted {
                Control::Stop if self.stopping => "already_stopping".into(),
                Control::Stop => {
                    // A frozen tree cannot act on its graceful signal.
                    if self.paused() {
                        let _ = tree.resume();
                        self.end_pause(now, &mut effect, &mut extra);
                    }
                    self.stopping = true;
                    effect.stop = true;
                    "stopping".into()
                }
                Control::Quit | Control::Kill => {
                    effect.dump = wanted == Control::Quit;
                    match tree.kill() {
                        Ok(()) => {
                            self.killed = true;
                            effect.killed = true;
                            "killed".into()
                        }
                        Err(e) => format!("failed: {e}"),
                    }
                }
                Control::Checkpoint => {
                    effect.checkpoint = true;
                    "written".into()
                }
                Control::Reload => {
                    effect.reload = true;
                    "reloaded".into()
                }
                Control::Pause if self.paused() => "already_paused".into(),
                Control::Pause if self.stopping => "refused: stopping".into(),
                Control::Pause => match tree.pause() {
                    Ok(how) => {
                        self.paused_since = Some(now);
                        effect.paused = Some(true);
                        extra.insert("method".into(), how.into());
                        "paused".into()
                    }
                    Err(e) => format!("failed: {e}"),
                },
                Control::Resume if !self.paused() => "not_paused".into(),
                Control::Resume => match tree.resume() {
                    Ok(how) => {
                        extra.insert("method".into(), how.into());
                        self.end_pause(now, &mut effect, &mut extra);
                        "resumed".into()
                    }
                    Err(e) => format!("failed: {e}"),
                },
                Control::Ignore => "ignored".into(),
            }
        };
        let action = if duplicate {
            "drop"
        } else if outcome.starts_with("refused") {
            "refuse"
        } else {
            wanted.name()
        };
        let mut row = json!({
            "signal": req.signal.name(),
            "number": req.signal.number(),
            "via": req.via.name(),
            "sender": {"pid": req.sender_pid, "node": req.sender_node},
            "id": req.id,
            "action": action,
            "outcome": outcome,
        });
        for (k, v) in extra {
            row[k] = v;
        }
        (effect, row)
    }

    fn end_pause(
        &mut self,
        now: u64,
        effect: &mut Effect,
        extra: &mut serde_json::Map<String, Value>,
    ) {
        if let Some(at) = self.paused_since.take() {
            let d = now.saturating_sub(at);
            self.paused_total += d;
            effect.paused = Some(false);
            effect.resumed_after = Some(d);
            extra.insert("paused_ms".into(), d.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signals::{POSIX, by_name};

    #[derive(Default)]
    struct Fake {
        calls: Vec<&'static str>,
    }
    impl Tree for Fake {
        fn pause(&mut self) -> io::Result<&'static str> {
            self.calls.push("pause");
            Ok("fake freeze")
        }
        fn resume(&mut self) -> io::Result<&'static str> {
            self.calls.push("resume");
            Ok("fake thaw")
        }
        fn kill(&mut self) -> io::Result<()> {
            self.calls.push("kill");
            Ok(())
        }
    }

    fn req(name: &str, via: Via, pid: Option<u32>) -> Request {
        Request {
            signal: by_name(name).unwrap(),
            via,
            sender_pid: pid,
            sender_node: pid.map(|p| format!("node-{p}")),
            id: None,
            value: None,
        }
    }

    #[test]
    fn a_repeated_request_id_pauses_once() {
        // Study item 6: TSTP delivered twice with one id.
        let mut state = State::default();
        let mut tree = Fake::default();
        let mut tstp = req("TSTP", Via::Object, Some(1));
        tstp.id = Some("r-1".into());
        let (e, row) = state.handle(&tstp, &mut tree, |_| false, 0);
        assert_eq!(e.paused, Some(true));
        assert_eq!(row["id"], "r-1");
        // Resume in between, so a second pause would act on the tree.
        let (e, _) = state.handle(&req("CONT", Via::Object, Some(1)), &mut tree, |_| false, 10);
        assert_eq!(e.paused, Some(false));
        let (e, row) = state.handle(&tstp, &mut tree, |_| false, 20);
        assert_eq!(e, Effect::default());
        assert_eq!(row["outcome"], "duplicate");
        assert_eq!(row["action"], "drop");
        assert_eq!(tree.calls, ["pause", "resume"]);
        assert!(!state.paused());
        // Another id pauses again.
        tstp.id = Some("r-2".into());
        let (e, _) = state.handle(&tstp, &mut tree, |_| false, 30);
        assert_eq!(e.paused, Some(true));
    }

    #[test]
    fn the_object_admits_only_outside_senders_of_accepted_signals() {
        let inside = |p| p == 5;
        assert_eq!(admit(Signal::TERM, 6, inside), Ok(()));
        assert_eq!(
            admit(Signal::TERM, 5, inside),
            Err("refused: sender inside the run's tree".into())
        );
        assert_eq!(
            admit(by_name("WINCH").unwrap(), 6, inside),
            Err("refused: not accepted by a run".into())
        );
    }

    #[test]
    fn the_table_covers_every_posix_signal() {
        use Control::*;
        let want = [
            ("HUP", Stop),
            ("INT", Stop),
            ("QUIT", Quit),
            ("KILL", Kill),
            ("USR1", Checkpoint),
            ("USR2", Reload),
            ("TERM", Stop),
            ("CONT", Resume),
            ("STOP", Pause),
            ("TSTP", Pause),
        ];
        for name in POSIX {
            let s = by_name(name).unwrap();
            let expected = want
                .iter()
                .find(|(n, _)| *n == name)
                .map_or(Ignore, |(_, c)| *c);
            assert_eq!(control(s), expected, "{name}");
            assert_eq!(accepted(s), expected != Ignore, "{name}");
        }
        // Never acted on: the wrapper's own housekeeping signals (D3).
        for name in ["CHLD", "PIPE", "TTIN", "TTOU"] {
            assert_eq!(control(by_name(name).unwrap()), Ignore, "{name}");
        }
        assert_eq!(control(a2a_cancel()), Stop);
        assert_eq!(object_name(42), "aeon-run-42");
    }

    #[test]
    fn every_signal_gets_one_row_with_its_sender() {
        // D2: nothing received is dropped unrecorded.
        for name in POSIX {
            let mut state = State::default();
            let mut tree = Fake::default();
            let (_, row) = state.handle(&req(name, Via::Object, Some(7)), &mut tree, |_| false, 0);
            assert_eq!(row["number"], by_name(name).unwrap().number(), "{name}");
            assert_eq!(row["sender"]["pid"], 7);
            assert_eq!(row["sender"]["node"], "node-7");
            assert_eq!(row["via"], "object");
            assert!(row["outcome"].is_string());
            let s = by_name(name).unwrap();
            if !accepted(s) {
                assert_eq!(row["action"], "refuse", "{name}");
                assert!(tree.calls.is_empty(), "{name} touched the tree");
            }
        }
    }

    #[test]
    fn a_sender_inside_the_tree_is_refused() {
        let mut state = State::default();
        let mut tree = Fake::default();
        for name in ["KILL", "TSTP", "TERM"] {
            let (effect, row) =
                state.handle(&req(name, Via::Object, Some(99)), &mut tree, |p| p == 99, 0);
            assert_eq!(row["outcome"], "refused: sender inside the run's tree");
            assert_eq!(effect, Effect::default());
        }
        assert!(tree.calls.is_empty());
        let (_, row) = state.handle(&req("WINCH", Via::Os, None), &mut tree, |_| false, 0);
        assert_eq!(row["outcome"], "ignored");
    }

    #[test]
    fn pause_is_a_state_and_duplicates_are_dropped() {
        let mut state = State::default();
        let mut tree = Fake::default();
        let (e, row) = state.handle(
            &req("TSTP", Via::Object, Some(1)),
            &mut tree,
            |_| false,
            1_000,
        );
        assert_eq!(e.paused, Some(true));
        assert_eq!(row["method"], "fake freeze");
        let (e, row) = state.handle(
            &req("TSTP", Via::Object, Some(1)),
            &mut tree,
            |_| false,
            1_500,
        );
        assert_eq!(row["outcome"], "already_paused");
        assert_eq!(e.paused, None);
        assert!(state.paused());
        let (e, row) = state.handle(
            &req("CONT", Via::Object, Some(1)),
            &mut tree,
            |_| false,
            4_000,
        );
        assert_eq!(e.resumed_after, Some(3_000));
        assert_eq!(row["paused_ms"], 3_000);
        let (_, row) = state.handle(
            &req("CONT", Via::Object, Some(1)),
            &mut tree,
            |_| false,
            5_000,
        );
        assert_eq!(row["outcome"], "not_paused");
        assert_eq!(tree.calls, ["pause", "resume"]);
        assert_eq!(state.paused_ms(9_000), 3_000);
    }

    #[test]
    fn the_deadline_moves_out_by_the_pause() {
        let mut state = State::default();
        let mut tree = Fake::default();
        state.handle(
            &req("STOP", Via::Object, Some(1)),
            &mut tree,
            |_| false,
            1_000,
        );
        // Paused: no deadline, however long.
        assert!(!state.deadline_reached(10_000, 50_000));
        state.handle(
            &req("CONT", Via::Object, Some(1)),
            &mut tree,
            |_| false,
            61_000,
        );
        assert!(!state.deadline_reached(10_000, 69_999));
        assert!(state.deadline_reached(10_000, 70_000));
    }

    #[test]
    fn stops_are_idempotent_and_thaw_first() {
        let mut state = State::default();
        let mut tree = Fake::default();
        state.handle(&req("TSTP", Via::Os, None), &mut tree, |_| false, 0);
        let (e, row) = state.handle(&req("TERM", Via::Object, Some(3)), &mut tree, |_| false, 10);
        assert!(e.stop);
        assert_eq!(e.paused, Some(false));
        assert_eq!(row["outcome"], "stopping");
        let (e, row) = state.handle(&req("INT", Via::Os, None), &mut tree, |_| false, 20);
        assert!(!e.stop);
        assert_eq!(row["outcome"], "already_stopping");
        assert_eq!(tree.calls, ["pause", "resume"]);
        let (e, _) = state.handle(&req("TSTP", Via::Os, None), &mut tree, |_| false, 30);
        assert_eq!(e.paused, None, "no pause while stopping");
    }

    #[test]
    fn quit_dumps_then_kills_and_kill_kills() {
        let mut state = State::default();
        let mut tree = Fake::default();
        let (e, row) = state.handle(&req("QUIT", Via::Object, Some(1)), &mut tree, |_| false, 0);
        assert!(e.dump && e.killed);
        assert_eq!(row["action"], "dump_and_kill");
        let (e, row) = state.handle(&req("KILL", Via::Object, Some(1)), &mut tree, |_| false, 0);
        assert!(!e.killed);
        assert_eq!(row["outcome"], "already_killed");
        assert_eq!(tree.calls, ["kill"]);
        let mut state = State::default();
        let (e, _) = state.handle(&req("USR1", Via::Object, Some(1)), &mut tree, |_| false, 0);
        assert!(e.checkpoint);
        let (e, _) = state.handle(&req("USR2", Via::Object, Some(1)), &mut tree, |_| false, 0);
        assert!(e.reload);
    }
}
