// SPDX-License-Identifier: BSD-3-Clause
//! All live times are monotonic milliseconds since launch. Replay uses the same
//! thresholds with UTC milliseconds reconstructed from the run log.
use serde_json::json;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::{fs, io, path::Path, time::Duration};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub role: &'static str,
    pub size: &'static str,
    quiet: u64,
    pub(super) probation: bool,
    cap: u64,
}
const MIN: u64 = 60_000;
const WINDOW: usize = 400;
const MAX_LINE: usize = 65536;
const AIDER_LIMIT: u64 = 300 * 1024;

/// Keep partial lines separate across pipes, but count completed lines together.
#[derive(Default)]
pub(super) struct LogWindow {
    partial: [Vec<u8>; 2],
    /// As they came; compared by their words only when a loop is looked for.
    lines: VecDeque<Vec<u8>>,
    bytes: u64,
    edited: bool,
}

impl LogWindow {
    pub fn append(&mut self, pipe: usize, bytes: &[u8]) {
        self.bytes = self.bytes.saturating_add(bytes.len() as u64);
        let pending = &mut self.partial[pipe];
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            // One extra byte marks overflow. Never count a truncated prefix.
            pending.extend(part.iter().take(MAX_LINE + 1 - pending.len()));
            if !part.ends_with(b"\n") {
                continue;
            }
            if pending.len() > MAX_LINE {
                pending.clear();
            }
            // An edit is told by the first word of a line; few start so.
            let first = pending.trim_ascii_start().first();
            if !self.edited && first.is_some_and(|b| b"cC[<d-@".contains(b) || *b >= 0x80) {
                self.edited = edit_marker(&words(pending));
            }
            // The oldest line lends its memory to the newest.
            let mut line = match self.lines.len() {
                WINDOW => self.lines.pop_front().unwrap_or_default(),
                _ => Vec::new(),
            };
            line.clear();
            line.shrink_to(4096);
            line.extend_from_slice(pending);
            pending.clear();
            self.lines.push_back(line);
        }
    }

    fn looping(&self, agent: &str) -> Option<String> {
        let mut counts = HashMap::new();
        let lines: Vec<String> = self.lines.iter().map(|l| words(l)).collect();
        for line in lines.iter().filter(|s| !s.is_empty()) {
            *counts.entry(line.as_str()).or_insert(0usize) += 1;
        }
        // Prefer the earliest line in a tie.
        let (line, count) = lines
            .iter()
            .rev()
            .filter_map(|s| counts.get(s.as_str()).map(|&n| (s.as_str(), n)))
            .max_by_key(|&(_, n)| n)
            .unwrap_or(("no edit", 0));
        let oversized =
            agent.eq_ignore_ascii_case("aider") && !self.edited && self.bytes > AIDER_LIMIT;
        if count * 100 <= WINDOW * 30 && !oversized {
            return None;
        }
        let preview: String = line.chars().take(200).filter(|c| !c.is_control()).collect();
        Some(format!("looping: {preview} x{count}"))
    }
}

/// A line without what only its spacing differs in.
fn words(line: &[u8]) -> String {
    let line = String::from_utf8_lossy(line);
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn edit_marker(line: &str) -> bool {
    let hash = |s: &str| (7..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit());
    if let Some(rest) = line
        .strip_prefix("commit ")
        .or_else(|| line.strip_prefix("Commit "))
    {
        return hash(rest.split(' ').next().unwrap_or_default());
    }
    if let Some((head, _)) = line.strip_prefix('[').and_then(|s| s.split_once(']'))
        && let Some((branch, rest)) = head.split_once(' ')
    {
        return !branch.is_empty() && hash(rest.strip_prefix("(root-commit) ").unwrap_or(rest));
    }
    line == "<<<<<<< SEARCH"
        || line.starts_with("<<<<<<< SEARCH ")
        || line.starts_with("diff --git ")
        || line.starts_with("--- a/")
        || line.starts_with("--- /dev/null")
        || line
            .strip_prefix("@@ -")
            .and_then(|s| s.split_once([',', ' ']))
            .is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}
const fn limits(role: &'static str, size: &'static str, hours: u64) -> Limits {
    Limits {
        role,
        size,
        quiet: 10 * MIN,
        probation: false,
        cap: hours * 60 * MIN,
    }
}
const TABLE: [Limits; 6] = [
    limits("code", "small", 2),
    limits("code", "medium", 4),
    limits("code", "large", 6),
    limits("review", "small", 1),
    limits("review", "medium", 2),
    limits("review", "large", 3),
];
impl Limits {
    pub fn lookup(role: &str, size: &str) -> Option<Self> {
        TABLE.into_iter().find(|l| l.role == role && l.size == size)
    }
    /// The limits of a run that goes on after a sleep, having run for `ran`
    /// ms before: the hard cap has that much less left, a minute at least.
    pub(super) fn after(self, ran: u64) -> Self {
        Self {
            cap: self.cap.saturating_sub(ran).max(MIN),
            ..self
        }
    }
    pub(super) fn state(self, elapsed: u64, last: u64) -> State {
        let idle = elapsed.saturating_sub(last);
        if elapsed >= self.cap {
            State::Stalled("stalled: hard cap reached")
        } else if idle >= self.stall_ms() {
            State::Stalled("stalled: no progress")
        } else if idle >= self.quiet {
            State::Quiet
        } else {
            State::Running
        }
    }
    fn stall_ms(self) -> u64 {
        if self.probation {
            crate::prompt::tune::STALL_MINUTES * MIN
        } else {
            30 * MIN
        }
    }
}
impl Default for Limits {
    fn default() -> Self {
        TABLE[1]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum State {
    #[default]
    Running,
    Quiet,
    Stalled(&'static str),
    FinishedUnreviewed,
    Closed,
}
impl State {
    pub fn name(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Quiet => "quiet",
            Self::Stalled(_) => "stalled",
            Self::FinishedUnreviewed => "finished-unreviewed",
            Self::Closed => "closed",
        }
    }
    pub fn ended(exit: Option<i64>, reviewed: bool, age: u64) -> Self {
        if exit == Some(0) && !reviewed && age >= 120 * MIN {
            Self::FinishedUnreviewed
        } else {
            Self::Closed
        }
    }
}

#[derive(Default, Clone, Copy)]
pub(super) struct Progress {
    pub output: u64,
    pub cpu: u64,
    pub tokens: [u64; 2],
    pub worktree: Option<u64>,
}
#[derive(Default)]
pub(super) struct Watchdog {
    pub loop_reason: Option<String>,
    pub checked_at: u64,
    pub limits: Limits,
    pub previous: Progress,
    pub last: u64,
    pub state: State,
    /// Time the run spent paused: not counted by any clock.
    pub paused: u64,
}
impl Watchdog {
    /// The run was paused for `ms`: its clocks move out by that much, so a
    /// pause is neither idle time nor time against the hard cap.
    pub fn resume(&mut self, ms: u64) {
        self.paused = self.paused.saturating_add(ms);
        self.last = self.last.saturating_add(ms);
        self.checked_at = self.checked_at.saturating_add(ms);
    }

    pub fn sample(
        &mut self,
        now: u64,
        progress: Progress,
        agent: &str,
        output: &std::sync::Mutex<LogWindow>,
    ) -> bool {
        let changed = self.tick(now, progress);
        if !matches!(self.state, State::Stalled(_)) && now.saturating_sub(self.checked_at) >= MIN {
            self.checked_at = now;
            self.loop_reason = output.lock().unwrap().looping(agent);
            if self.loop_reason.is_some() {
                self.state = State::Stalled("looping");
                return true;
            }
        }
        changed
    }
    pub fn tick(&mut self, now: u64, mut sample: Progress) -> bool {
        if matches!(self.state, State::Stalled(_)) {
            return false;
        }
        let old = self.previous;
        sample.worktree = sample.worktree.or(old.worktree);
        if sample.output > old.output
            || sample.cpu > old.cpu
            || sample.tokens.iter().zip(old.tokens).any(|(&a, b)| a > b)
            || old.worktree.is_some() && sample.worktree != old.worktree
        {
            self.last = now;
        }
        self.previous = sample;
        let next = self.limits.state(
            now.saturating_sub(self.paused),
            self.last.saturating_sub(self.paused),
        );
        let changed = next != self.state;
        self.state = next;
        changed
    }
    pub fn stop_if_stalled(
        &self,
        tree: &mut impl ProcessTree,
        elapsed: impl FnMut() -> Duration,
        pause: impl FnMut(),
    ) -> io::Result<bool> {
        if !matches!(self.state, State::Stalled(_)) {
            return Ok(false);
        }
        stop(tree, elapsed, pause)?;
        Ok(true)
    }
    pub fn end(&self, exit: i32, elapsed: u64) -> serde_json::Value {
        let mut row = json!({"event":"end","exit":exit,"wall_s":elapsed/1000});
        if let State::Stalled(reason) = self.state {
            let reason = self.loop_reason.as_deref().unwrap_or(reason);
            row = json!({"event":"end","exit":-1,"wall_s":self.last/1000,"reason":reason});
        }
        row
    }
}

/// Beside `wall_s`, the real time of a run, its end tells `active_s`: the
/// part of it without pause or freeze, of `elapsed` and `paused` ms. Never
/// more than `wall_s`, which for a stalled run ends at its last progress.
pub(super) fn active(end: &mut serde_json::Value, elapsed: u64, paused: u64) {
    let active = elapsed.saturating_sub(paused) / 1000;
    let wall = end["wall_s"].as_u64().unwrap_or(active);
    end["active_s"] = active.min(wall).into();
}

pub(super) trait ProcessTree {
    fn graceful(&mut self);
    fn done(&mut self) -> io::Result<bool>;
    fn force(&mut self) -> io::Result<()>;
    /// How long it may take to end by itself, asked again at each look.
    fn grace(&self) -> Duration {
        super::GRACE
    }
}

pub(super) fn stop(
    tree: &mut impl ProcessTree,
    mut elapsed: impl FnMut() -> Duration,
    mut pause: impl FnMut(),
) -> io::Result<()> {
    tree.graceful();
    loop {
        if tree.done()? {
            return Ok(());
        }
        if elapsed() >= tree.grace() {
            return tree.force();
        }
        pause();
    }
}

// Hash file metadata without following symlinks or counting the wrapper's
// own writes. Bound the walk and keep the previous sample on an incomplete scan.
pub(super) fn fingerprint(root: &Path, logs: &Path) -> Option<u64> {
    let mut result = 0;
    walk(root, logs, |_, _, state| result ^= state)?;
    Some(result)
}

/// Every file by the hash of its path, with the hash of its state; None when
/// the walk was cut short. What a build or a test leaves behind is no file
/// here: it says nothing about what was changed.
pub(crate) fn files(root: &Path, logs: &Path) -> Option<BTreeMap<u64, u64>> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut found = BTreeMap::new();
    walk(root, logs, |path, name, state| {
        let made = path
            .strip_prefix(root)
            .unwrap_or(path)
            .iter()
            .any(|part| crate::bench::by_product(&part.to_string_lossy()));
        if !made && !crate::bench::by_product(name) {
            let mut hash = DefaultHasher::new();
            path.hash(&mut hash);
            found.insert(hash.finish(), state);
        }
    })?;
    Some(found)
}

fn walk(root: &Path, logs: &Path, mut found: impl FnMut(&Path, &str, u64)) -> Option<()> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut stack = vec![root.to_owned()];
    let mut remaining = 100_000usize;
    while let Some(dir) = stack.pop() {
        for item in fs::read_dir(dir).ok()? {
            remaining = remaining.checked_sub(1)?;
            let item = item.ok()?;
            let path = item.path();
            let ty = item.file_type().ok()?;
            if ty.is_dir() {
                if path != logs && item.file_name() != ".git" && item.file_name() != "target" {
                    stack.push(path)
                }
            } else if ty.is_file() {
                if path.parent() == Some(logs)
                    && matches!(
                        item.file_name().to_str(),
                        Some(
                            "actions.jsonl"
                                | "stdout.log"
                                | "stderr.log"
                                | "ledger.jsonl"
                                | "flags.jsonl"
                                | "tokens.json"
                                | super::record::FILE
                        )
                    )
                {
                    continue;
                }
                let meta = item.metadata().ok()?;
                let mut hash = DefaultHasher::new();
                path.hash(&mut hash);
                meta.len().hash(&mut hash);
                meta.modified().ok()?.hash(&mut hash);
                found(&path, &item.file_name().to_string_lossy(), hash.finish());
            }
        }
    }
    Some(())
}
pub(super) fn tokens(dir: &Path) -> Option<[u64; 2]> {
    use std::io::Read;
    let path = dir.join("tokens.json");
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let row: serde_json::Value =
        serde_json::from_reader(fs::File::open(path).ok()?.take(4096)).ok()?;
    Some([row["in"].as_u64()?, row["out"].as_u64()?])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// A pause longer than the stall limit, then a
    /// resume, is no stall; nor does the pause count against the hard cap.
    #[test]
    fn a_pause_is_not_a_stall() {
        let limits = Limits::lookup("code", "small").unwrap();
        let mut dog = Watchdog {
            limits,
            ..Watchdog::default()
        };
        let busy = |cpu| Progress {
            cpu,
            ..Progress::default()
        };
        dog.tick(MIN, busy(1));
        // Paused at 1 min for 3 hours; the loop skips the watchdog meanwhile.
        dog.resume(180 * MIN);
        dog.tick(182 * MIN, busy(1));
        assert_eq!(dog.state, State::Running);
        // The hard cap (2 h of running) is reached by running time only.
        dog.tick(180 * MIN + 2 * 60 * MIN - 1, busy(2));
        assert!(!matches!(dog.state, State::Stalled(_)));
        dog.tick(180 * MIN + 2 * 60 * MIN, busy(3));
        assert_eq!(dog.state, State::Stalled("stalled: hard cap reached"));
    }

    #[test]
    fn lookup_finds_each_table_row_with_its_cap() {
        for (role, size, hours) in [
            ("code", "small", 2),
            ("code", "medium", 4),
            ("code", "large", 6),
            ("review", "small", 1),
            ("review", "medium", 2),
            ("review", "large", 3),
        ] {
            let found = Limits::lookup(role, size).unwrap();
            assert_eq!(found.role, role);
            assert_eq!(found.size, size);
            assert_eq!(found.cap, hours * 60 * MIN);
        }
    }

    #[test]
    fn lookup_rejects_unknown_role_or_size() {
        assert!(Limits::lookup("unknown", "small").is_none());
        assert!(Limits::lookup("code", "unknown").is_none());
        assert!(Limits::lookup("review", "huge").is_none());
        assert!(Limits::lookup("", "").is_none());
    }

    #[test]
    fn state_uses_quiet_stall_and_cap_thresholds() {
        let limits = Limits::lookup("code", "small").unwrap();
        assert_eq!(limits.state(10 * MIN - 1, 0), State::Running);
        assert_eq!(limits.state(10 * MIN, 0), State::Quiet);
        assert_eq!(
            limits.state(30 * MIN, 0),
            State::Stalled("stalled: no progress")
        );
        let cap = 2 * 60 * MIN;
        assert_eq!(
            limits.state(cap, cap),
            State::Stalled("stalled: hard cap reached")
        );
    }

    #[test]
    fn ended_marks_only_old_unreviewed_successes() {
        assert_eq!(
            State::ended(Some(0), false, 120 * MIN),
            State::FinishedUnreviewed
        );
        assert_eq!(State::ended(Some(0), false, 120 * MIN - 1), State::Closed);
        assert_eq!(State::ended(Some(0), true, 120 * MIN), State::Closed);
        assert_eq!(State::ended(Some(1), false, 120 * MIN), State::Closed);
        assert_eq!(State::ended(None, false, 120 * MIN), State::Closed);
    }

    #[test]
    fn each_signal_resumes_quiet_run() {
        let mut dog = Watchdog::default();
        let mut p = Progress {
            worktree: Some(3),
            ..Progress::default()
        };
        dog.tick(0, p);
        for i in 1..=5 {
            let now = i * 11 * MIN;
            assert!(!dog.tick(now - MIN - 1, p));
            assert!(dog.tick(now - MIN, p));
            assert_eq!(dog.state, State::Quiet);
            assert!(!dog.tick(now - 1, p));
            match i {
                1 => p.output += 2,
                2 => p.cpu += 1,
                3 => p.tokens[0] += 1,
                4 => p.tokens[1] += 1,
                _ => p.worktree = Some(2),
            }
            assert!(dog.tick(now, p));
            assert_eq!(dog.state, State::Running);
            assert_eq!(dog.last, now);
        }
    }

    #[test]
    fn active_runs_hit_their_role_and_size_cap() {
        for (role, hours) in [("review", [1, 2, 3]), ("code", [2, 4, 6])] {
            for (size, h) in ["small", "medium", "large"].into_iter().zip(hours) {
                let cap = h * 60 * MIN;
                let mut dog = Watchdog {
                    limits: Limits::lookup(role, size).unwrap(),
                    ..Watchdog::default()
                };
                for now in (0..cap).step_by(MIN as usize) {
                    assert!(!dog.tick(
                        now,
                        Progress {
                            cpu: now,
                            ..Progress::default()
                        }
                    ));
                }
                assert!(dog.tick(
                    cap,
                    Progress {
                        cpu: cap,
                        ..Progress::default()
                    }
                ));
                assert_eq!(dog.end(0, cap)["reason"], "stalled: hard cap reached");
            }
        }
    }

    struct FakeTree {
        done: bool,
        calls: Vec<&'static str>,
    }
    impl ProcessTree for FakeTree {
        fn graceful(&mut self) {
            self.calls.push("graceful")
        }
        fn done(&mut self) -> io::Result<bool> {
            Ok(self.done)
        }
        fn force(&mut self) -> io::Result<()> {
            self.calls.push("force");
            Ok(())
        }
    }
    #[test]
    fn active_loop_stops_on_minute_check_and_survives_clean_exit() {
        let mut dog = Watchdog::default();
        let output = std::sync::Mutex::new(LogWindow::default());
        let mut progress = Progress::default();
        {
            let mut log = output.lock().unwrap();
            log.append(0, &b"retry 7\n".repeat(120));
            log.append(0, b"  retry");
            log.append(1, b"retry 8\n");
            progress.output = log.bytes;
        }
        assert!(!dog.sample(MIN, progress, "Codex", &output));
        output.lock().unwrap().append(0, b"\t7\r\n");
        progress.output += 4;
        assert!(!dog.sample(2 * MIN - 1, progress, "Codex", &output));
        progress.cpu += 1;
        assert!(dog.sample(2 * MIN, progress, "Codex", &output));
        let mut tree = FakeTree {
            done: true,
            calls: vec![],
        };
        assert!(
            dog.stop_if_stalled(&mut tree, || Duration::ZERO, || panic!())
                .unwrap()
        );
        assert_eq!(tree.calls, ["graceful"]);
        let mut end = dog.end(0, 2 * MIN);
        assert_eq!(end["exit"], -1);
        assert_eq!(end["reason"], "looping: retry 7 x121");
        // What it ran is never more than the time its end tells.
        let wall = end["wall_s"].as_u64().unwrap();
        active(&mut end, 40 * MIN, 0);
        assert_eq!(end["active_s"], wall);
        let mut plain = json!({"event":"end","exit":0,"wall_s":3600});
        active(&mut plain, 60 * MIN, 25 * MIN);
        assert_eq!(plain["active_s"], 35 * 60);
        active(&mut plain, 60 * MIN, 90 * MIN);
        assert_eq!(plain["active_s"], 0);

        let dir = crate::scratch::test_dir("loop");
        end["run_id"] = "r".into();
        fs::write(dir.join("ledger.jsonl"), format!("{end}\n")).unwrap();
        fs::write(
            dir.join("actions.jsonl"),
            "{\"type\":\"end\",\"run_id\":\"r\",\"exit_code\":-1}\n",
        )
        .unwrap();
        let summary = super::super::summarize(&dir, &[]).unwrap();
        let row: serde_json::Value = serde_json::from_str(&summary.to_json()).unwrap();
        assert_eq!(row["exit_code"], -1);
        assert_eq!(row["reason"], end["reason"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn blank_lines_age_repeats_out_of_the_window() {
        let mut log = LogWindow::default();
        log.append(1, &b"retry\n".repeat(121));
        log.append(0, &b" \n".repeat(279));
        assert_eq!(
            log.looping("review").as_deref(),
            Some("looping: retry x121")
        );
        log.append(0, b"\n");
        assert_eq!(log.looping("review"), None);
    }

    #[test]
    fn oversized_aider_log_needs_evidence_of_edits() {
        let mut log = LogWindow::default();
        log.append(0, &vec![b'x'; 300 * 1024]);
        assert_eq!(log.looping("Aider"), None);
        log.append(0, b"\n");
        assert_eq!(log.looping("Aider").as_deref(), Some("looping: no edit x0"));
        assert_eq!(log.looping("Codex"), None);
        for marker in [
            "<<<<<<< SEARCH",
            "diff --git a/a b/a",
            "--- a/file",
            "@@ -1,2 +1 @@",
            "commit abc1234",
            "[main abc1234] title",
        ] {
            let mut log = LogWindow::default();
            log.append(1, marker.as_bytes());
            log.append(1, &b"\n".repeat(401));
            log.append(0, &vec![b'x'; 300 * 1024]);
            assert_eq!(log.looping("aider"), None, "{marker}");
        }
    }

    #[test]
    fn stall_stops_tree_and_charges_only_progress() {
        for done in [true, false] {
            let mut tree = FakeTree {
                done,
                calls: vec![],
            };
            let clock = Cell::new(Duration::ZERO);
            let mut dog = Watchdog::default();
            let p = Progress {
                cpu: 10,
                ..Progress::default()
            };
            dog.tick(12_345, p);
            let deadline = 12_345 + 30 * MIN;
            dog.tick(deadline - 1, p);
            let stop_now = |dog: &Watchdog, tree: &mut FakeTree| {
                dog.stop_if_stalled(
                    tree,
                    || clock.get(),
                    || clock.set(clock.get() + Duration::from_millis(50)),
                )
                .unwrap()
            };
            assert!(!stop_now(&dog, &mut tree));
            assert!(dog.tick(deadline, p));
            assert!(stop_now(&dog, &mut tree));
            if done {
                assert_eq!(tree.calls, ["graceful"]);
                assert_eq!(clock.get(), Duration::ZERO)
            } else {
                assert_eq!(tree.calls, ["graceful", "force"]);
                assert_eq!(clock.get(), Duration::from_secs(30));
            }
            assert!(!dog.tick(deadline + 800, Progress { cpu: 30, ..p }));
            assert_eq!(
                dog.end(0, deadline + 800),
                json!({"event":"end","exit":-1,"wall_s":12,"reason":"stalled: no progress"})
            );
        }
    }

    #[test]
    fn worktree_excludes_supervisor_writes_and_reads_counters() {
        let dir = crate::scratch::test_dir("tree");
        let logs = dir.join("logs");
        fs::create_dir_all(&logs).unwrap();
        let before = fingerprint(&dir, &logs).unwrap();
        fs::write(logs.join("actions.jsonl"), "sample").unwrap();
        fs::write(logs.join("tokens.json"), r#"{"in":1,"out":4}"#).unwrap();
        assert_eq!(tokens(&logs), Some([1, 4]));
        assert_eq!(fingerprint(&dir, &logs), Some(before));
        let same_dir = fingerprint(&dir, &dir).unwrap();
        fs::write(dir.join("flags.jsonl"), "flag").unwrap();
        assert_eq!(fingerprint(&dir, &dir), Some(same_dir));
        fs::remove_file(dir.join("flags.jsonl")).unwrap();
        fs::write(dir.join("source"), "edit").unwrap();
        assert_ne!(fingerprint(&dir, &logs).unwrap(), before);
        fs::remove_dir_all(dir).unwrap();
    }
}
