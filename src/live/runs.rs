// SPDX-License-Identifier: BSD-3-Clause
//! Live runs list: one row per live process in the instance store. A run's
//! details drop when its process exits; ordering is by start time, never by
//! any score.
use super::feed::{self, Reported};
use super::origin::{self, Origin};
use super::{Time, label, worker::Worker};
use crate::{
    instances::LiveRow,
    sessions::turn::{Clock, Turn},
    words::{age, folder_name, processor, short},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Run {
    /// The pid; `pid/<id>` for a subagent or session inside a process.
    pub id: String,
    /// 0 for a session, 1 for its subagents, 2 for theirs.
    pub depth: usize,
    pub began: Option<Time>,
    /// `Agent·model·effort`, what was not reported said in words.
    pub who: String,
    /// The provider row it belongs to.
    pub provider: String,
    /// The model row it belongs to; None while its model or effort is unknown.
    pub model: Option<String>,
    pub task: Option<String>,
    /// The session's or subagent's own title.
    pub title: Option<String>,
    /// The title is of the task it started with, and it may have another now.
    pub started: bool,
    /// Its session told it the task it has now.
    pub handed: bool,
    /// Its own model, said on an agent's row when it is not its session's.
    pub other_model: Option<String>,
    /// How it was started, when that can be told.
    pub origin: Option<Origin>,
    /// What its session's turn did, when its log says.
    pub turn: Option<Turn>,
    /// The session's own status, a recognised stage, or the watchdog's word.
    pub state: String,
    /// `slow`, or its priority on this computer when that is not the normal
    /// one.
    pub pace: Option<String>,
    /// Fresh input and output tokens so far, where they were cheap to read.
    pub tokens: Option<(u64, u64)>,
    /// The real time: seconds since it started, its rests included. For a
    /// conversation in an app, which has no `began`, since it last changed.
    pub elapsed: Option<i64>,
    /// Its time in turns, where its session's log tells.
    pub turns: Option<Clock>,
    /// The seconds it worked: in turns, or for a run of `aeon run` its time
    /// without pauses and freezes. None where no source tells.
    pub worked: Option<i64>,
    /// Between turns, while a command it started still runs.
    pub waits: bool,
    /// Processor time of its own processes in milliseconds; None for one
    /// inside another process.
    pub cpu_ms: Option<u64>,
    pub worktree: Option<PathBuf>,
    /// The worker line of what its events report.
    pub reported: Option<String>,
}

/// Lines added and removed in a worktree, and how many jobs work in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Change {
    pub added: u64,
    pub removed: u64,
    pub jobs: usize,
}

impl Change {
    /// A count that several jobs share is no single one's.
    fn show(self) -> String {
        let Self {
            added,
            removed,
            jobs,
        } = self;
        match jobs {
            0 | 1 => format!("+{added}/-{removed}"),
            n => format!("+{added}/-{removed} shared by {n} jobs"),
        }
    }
}

/// The change in each job's folder, keyed by its path.
pub(super) type Lines = BTreeMap<PathBuf, Option<Change>>;

/// One row per live process the store recorded. The watchdog judges OS
/// idle time of the process tree; a recognised stage the events report
/// that is past working takes its place. Ordering is by start time.
pub(super) fn list(
    live: &[LiveRow],
    reported: &BTreeMap<String, Reported>,
    idle: &BTreeMap<u32, i64>,
    now: Time,
) -> Vec<Run> {
    let mut rows: Vec<_> = live
        .iter()
        .map(|row| {
            let began = row.start.parse::<Time>().ok();
            let r = row.task.as_deref().and_then(|t| reported.get(t));
            Run {
                id: row.pid.to_string(),
                began,
                who: feed::who(row),
                model: feed::pair(&row.agent, row.model.as_deref(), row.effort.as_deref()),
                task: row.task.clone(),
                state: feed::state_word(r, idle.get(&row.pid).copied()).into(),
                tokens: r.and_then(|r| r.input_tokens.zip(r.output_tokens)),
                elapsed: began.map(|t| (now - t).num_seconds()),
                worktree: row.cwd.as_deref().map(PathBuf::from),
                ..Run::default()
            }
        })
        .collect();
    sort(&mut rows);
    rows
}

pub(super) fn sort(rows: &mut [Run]) {
    rows.sort_by(|a, b| {
        (a.began.is_none(), a.began, &a.id).cmp(&(b.began.is_none(), b.began, &b.id))
    });
}

/// Sum of `git diff --numstat` output; binary entries ("-") count nothing.
pub(super) fn numstat(raw: &[u8]) -> (u64, u64) {
    let mut sum = (0, 0);
    for line in raw.split(|&b| b == b'\n' || b == 0) {
        let mut cols = line.split(|&b| b == b'\t');
        let n = |c: Option<&[u8]>| {
            c.and_then(|c| std::str::from_utf8(c).ok()?.trim().parse::<u64>().ok())
        };
        if let (Some(a), Some(d)) = (n(cols.next()), n(cols.next())) {
            sum.0 += a;
            sum.1 += d;
        }
    }
    sum
}

/// The repository a folder lies in (the nearest one with a `.git`), else
/// the folder itself: a diff counts the whole of it.
pub(super) fn repository(path: &Path) -> PathBuf {
    let top = path.ancestors().find(|p| p.join(".git").exists());
    let text = top.unwrap_or(path).to_string_lossy().replace('\\', "/");
    let text = text.trim_end_matches('/');
    if cfg!(windows) {
        text.to_lowercase().into()
    } else {
        text.into()
    }
}

/// Diff readings for the jobs' folders. A missing folder or a failed diff
/// gives None, never an error.
pub(super) fn lines(runs: &[Run], diff: impl Fn(&Path) -> Option<Vec<u8>>) -> Lines {
    let mut out = Lines::new();
    let mut jobs = BTreeMap::<PathBuf, usize>::new();
    for path in runs.iter().filter_map(|r| r.worktree.as_ref()) {
        *jobs.entry(repository(path)).or_default() += 1;
    }
    for path in runs.iter().filter_map(|r| r.worktree.as_ref()) {
        if out.contains_key(path) {
            continue;
        }
        let reading = path.is_dir().then(|| diff(path)).flatten().map(|raw| {
            let (added, removed) = numstat(&raw);
            Change {
                added,
                removed,
                jobs: jobs[&repository(path)],
            }
        });
        out.insert(path.clone(), reading);
    }
    out
}

/// What `git diff` said, per repository.
type Changes = BTreeMap<PathBuf, Option<Vec<u8>>>;

/// The diffs of the jobs' repositories, on a thread of their own: one takes
/// up to seconds, and a look does not wait for it.
pub(super) struct Diffs {
    /// Asked with those wanted, and of these a folder of each that is due.
    worker: Option<Worker<(BTreeSet<PathBuf>, Changed), Changes>>,
    asked: BTreeMap<PathBuf, Instant>,
}

/// A folder of a repository to read again.
type Changed = Vec<(PathBuf, PathBuf)>;

impl Diffs {
    /// The least time between two diffs of one repository.
    const EVERY: Duration = Duration::from_secs(10);

    pub fn new(diff: impl Fn(&Path) -> Option<Vec<u8>> + Send + 'static) -> Self {
        let mut all = Changes::new();
        let read = move |(wanted, due): (BTreeSet<PathBuf>, Changed)| {
            all.retain(|repository, _| wanted.contains(repository));
            all.extend(due.into_iter().map(|(of, dir)| (of, diff(&dir))));
            all.clone()
        };
        Self {
            worker: Worker::new("aeon-diffs", read),
            asked: BTreeMap::new(),
        }
    }

    /// The newest ones; `wait` is for a print.
    pub fn poll(&mut self, now: Instant, jobs: &[Run], wait: Duration) -> Changes {
        let Some(worker) = &mut self.worker else {
            return Changes::new();
        };
        let mut dirs = BTreeMap::new();
        for dir in jobs.iter().filter_map(|r| r.worktree.as_ref()) {
            if dir.is_dir() {
                dirs.entry(repository(dir)).or_insert_with(|| dir.clone());
            }
        }
        self.asked.retain(|of, _| dirs.contains_key(of));
        let old = worker.answer();
        let due = |of: &PathBuf| {
            let last = self.asked.get(of);
            last.is_none_or(|t| now.duration_since(*t) >= Self::EVERY)
        };
        let wanted: BTreeSet<_> = dirs.keys().cloned().collect();
        let due: Changed = dirs.into_iter().filter(|(of, _)| due(of)).collect();
        if due.is_empty() || !worker.idle() {
            return old;
        }
        self.asked
            .extend(due.iter().map(|(of, _)| (of.clone(), now)));
        worker.ask((wanted, due), wait);
        worker.answer()
    }
}

/// Runtime diff of a worktree against its HEAD.
pub(super) fn git_diff(tree: &Path) -> Option<Vec<u8>> {
    let args = ["diff", "--numstat", "HEAD"];
    let out = crate::git::run(tree, &args, crate::git::SHORT).ok()?;
    out.status.success().then_some(out.stdout)
}

/// The change in the job's folder, once read.
fn changed(run: &Run, lines: &Lines) -> Option<Change> {
    lines.get(run.worktree.as_ref()?).copied().flatten()
}

/// The folder a job works in.
fn folder(run: &Run) -> Option<String> {
    let path = run.worktree.as_ref()?.to_str()?;
    let folder = Some(folder_name(path)).filter(|f| !f.is_empty());
    folder.map(|f| label(f, 64))
}

/// A title without the task ID the row says already, and without the signs
/// that joined it: `Coder: T1 parser` is `Coder: parser`.
pub(super) fn without(title: &str, id: &str) -> String {
    let part = |c: char| c.is_ascii_alphanumeric();
    let alone =
        |&at: &usize| !title[..at].ends_with(part) && !title[at + id.len()..].starts_with(part);
    let Some(at) = title.match_indices(id).map(|m| m.0).find(alone) else {
        return title.trim().to_owned();
    };
    let (mut before, mut after) = (title[..at].trim_end(), &title[at + id.len()..]);
    if let (Some(b), Some(a)) = (before.strip_suffix('('), after.strip_prefix(')')) {
        (before, after) = (b.trim_end(), a);
    }
    let joins = |c: char| c == ' ' || ":,;-\u{2013}\u{2014}".contains(c);
    let after = after.trim_start_matches(joins).trim_end();
    match (before.is_empty(), after.is_empty()) {
        (true, _) => after.to_owned(),
        (_, true) => before.trim_end_matches(joins).to_owned(),
        _ => format!("{before} {after}"),
    }
}

impl Run {
    /// The process it is, or runs in.
    pub fn pid(&self) -> Option<u32> {
        self.id.split('/').next()?.parse().ok()
    }

    /// The real time since it started, where its start is known.
    pub fn total(&self) -> Option<i64> {
        self.elapsed.filter(|_| self.began.is_some())
    }

    /// What of its real time it did not work.
    pub fn rested(&self) -> Option<i64> {
        let both = self.worked.zip(self.total());
        both.map(|(worked, total)| (total - worked).max(0))
    }

    /// Runs inside another process: a subagent, or a session an app hosts.
    pub fn inside(&self) -> bool {
        self.id.contains('/')
    }

    /// What kind of job it is and what says so: its task ID where it carries
    /// one, else TASK when it does work and CHAT when it only talks. `-` when
    /// that cannot be told. Judged from actions, not from intent.
    pub fn kind(&self) -> (String, String) {
        let given = match self.origin.as_ref().map(|o| o.word) {
            Some(origin::TASK) => Some("dispatched"),
            Some(origin::AGENT) => Some("a background agent"),
            _ => None,
        };
        let (kind, why) = match (&self.task, given, self.turn) {
            (Some(id), ..) => {
                let why = match (self.handed, self.started) {
                    (true, _) => "its session gave it this task",
                    (_, true) => "the task it started with; it may have another now",
                    _ => "its task ID",
                };
                return (label(id, 64), why.into());
            }
            (_, Some(why), _) => ("TASK", why),
            (_, _, Some(Turn::Work(did))) => ("TASK", did),
            (_, _, Some(Turn::Chat)) => ("CHAT", "no command run, no file changed"),
            (_, _, None) => ("-", "its session log does not say"),
        };
        (kind.into(), why.into())
    }

    /// The session's own title, else its folder. A task ID names its job
    /// already, so there only a title that says more counts.
    pub fn name(&self) -> Option<String> {
        match (&self.title, &self.task) {
            (Some(title), Some(id)) => Some(without(title, id)),
            (title, _) => title.clone(),
        }
        .map(|t| label(&t, 64))
        .filter(|t| !t.is_empty())
        .or_else(|| self.task.is_none().then(|| folder(self)).flatten())
    }

    /// The name in double quotes, so free text stands apart from the words
    /// Aeon adds around it.
    pub fn quoted(&self) -> Option<String> {
        Some(format!("\"{}\"", self.name()?.replace('"', "'")))
    }

    /// Where it runs: `app`, `terminal` or `agent`; a dispatched run has none.
    fn place(&self) -> Option<&'static str> {
        let word = self.origin.as_ref()?.word;
        (word != origin::TASK).then_some(word)
    }
}

fn joined<'a>(parts: impl IntoIterator<Item = Option<&'a str>>) -> String {
    let parts: Vec<_> = parts
        .into_iter()
        .flatten()
        .filter(|p| !p.is_empty())
        .collect();
    parts.join("  ")
}

/// A job's row, `indent` cells in: its kind, its name, its model where the
/// row above does not say it, where it runs, its state and age; what is
/// unknown is left out. Anything more goes on a second line, only when
/// there is something to show.
pub(super) fn row(
    run: &Run,
    lines: &Lines,
    indent: usize,
    width: usize,
) -> (Vec<String>, Vec<String>) {
    let (kind, _) = run.kind();
    let name = run.name();
    let quoted = run.quoted();
    let who = match run.depth {
        0 => run.model.is_none().then_some(&run.who),
        _ => run.other_model.as_ref(),
    };
    // The real time since it started, and no other: the rest is in its
    // details. A conversation in an app tells only when it last changed.
    let time = match (run.began, run.elapsed) {
        (None, Some(quiet)) => Some(format!("changed {} ago", short(quiet))),
        _ => run.total().map(|s| age(Some(s))),
    };
    let as_first = run.started.then_some("started as");
    let first = |who: Option<&String>| {
        joined([
            // `started as T1 "..."`, or behind the task it has now.
            as_first.filter(|_| !run.handed),
            Some(kind.as_str()),
            as_first.filter(|_| run.handed && quoted.is_some()),
            quoted.as_deref(),
            who.map(String::as_str),
            run.place(),
            Some(run.state.as_str()),
            run.pace.as_deref(),
            time.as_deref(),
        ])
    };
    let mut line = first(who);
    let mut more = Vec::new();
    if let Some(who) = who
        && indent + line.chars().count() > width
    {
        line = first(None);
        more.push(who.clone());
    }
    if let Some((i, o)) = run.tokens {
        more.push(format!("tokens {i}:{o}"));
    }
    if let Some(c) = changed(run, lines).filter(|c| (c.added, c.removed) != (0, 0)) {
        more.push(format!("lines {}", c.show()));
    }
    more.extend(folder(run).filter(|f| Some(f) != name.as_ref()));
    let mut out = Vec::new();
    super::panes::indented(&mut out, &line, indent, width);
    let mut second = Vec::new();
    if !more.is_empty() {
        super::panes::indented(&mut second, &more.join("  "), indent + 2, width);
    }
    (out, second)
}

/// The four times of a job in words; `-` for what no source tells.
pub(super) fn times(run: &Run) -> String {
    format!(
        "Real time {}  CPU time {}  worked {}  rested {}",
        age(run.total()),
        processor(run.cpu_ms),
        age(run.worked),
        age(run.rested())
    )
}

/// All that is known of a job, for its detail.
pub(super) fn facts(run: &Run, lines: &Lines) -> Vec<String> {
    let said = |v: &Option<String>| label(v.as_deref().unwrap_or("-"), 120);
    let (kind, why) = run.kind();
    let mut out = vec![
        format!("Agent {}", run.who),
        format!("Kind {kind} ({why})"),
        format!("Task {}  Title {}", said(&run.task), said(&run.title)),
    ];
    if let Some(o) = &run.origin {
        out.push(format!("Started as {} ({})", o.word, o.evidence));
    }
    let tokens = run.tokens.map_or("tokens not summed".into(), |(i, o)| {
        format!("tokens {i}:{o}")
    });
    let state = if run.state.is_empty() {
        "-"
    } else {
        &run.state
    };
    out.push(format!("State {state}  {tokens}"));
    out.push(times(run));
    if run.waits {
        out.push("Waits for a command it started: that time is rest".into());
    }
    if let Some(pace) = &run.pace {
        out.push(format!("On this computer: {pace}"));
    }
    if let Some(tree) = &run.worktree {
        let tree = label(&tree.display().to_string(), 120);
        out.push(format!("Worktree {tree}"));
        let lines = changed(run, lines).map_or("-".into(), Change::show);
        out.push(format!("Lines {lines}"));
    }
    out.extend(run.reported.clone());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pid: u32, agent: &str, task: &str, start: &str, cwd: Option<&str>) -> LiveRow {
        LiveRow {
            pid,
            agent: agent.into(),
            model: (agent == "Claude").then(|| "claude-opus-5-5".into()),
            effort: (agent == "Claude").then(|| "medium".into()),
            task: Some(task.into()),
            start: start.into(),
            cwd: cwd.map(str::to_owned),
        }
    }

    fn fixture() -> (Vec<Run>, PathBuf) {
        let home = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/runs");
        let wt = home.join("wt-claude-T9").display().to_string();
        let missing = home.join("src/wt-codex-T8").display().to_string();
        let live = [
            row(9, "Claude", "T9", "2026-12-17T11:55:00Z", Some(&wt)),
            row(8, "Codex", "T8", "2026-12-17T11:00:00Z", Some(&missing)),
            row(6, "Grok", "T6", "2026-12-17T11:10:00Z", None),
        ];
        let reported = BTreeMap::from([(
            "T6".to_owned(),
            Reported {
                stage: Some("dev.cdevents.change.created.0.4.0".into()),
                ..Default::default()
            },
        )]);
        let idle = BTreeMap::from([(9, 10), (8, 3600), (6, 5)]);
        let now = "2026-12-17T12:00:00Z".parse().unwrap();
        (list(&live, &reported, &idle, now), home)
    }

    fn text(runs: &[Run], lines: &Lines) -> String {
        let rows = runs.iter().map(|r| row_of(r, lines));
        rows.collect::<Vec<_>>().join("\n")
    }

    fn row_of(run: &Run, lines: &Lines) -> String {
        let (mut first, more) = super::row(run, lines, 2, 100);
        first.extend(more);
        first.join("\n")
    }

    #[test]
    fn a_name_stands_in_double_quotes_whatever_it_holds() {
        let mut run = Run {
            title: Some("Say \"hello\" to the parser".into()),
            turn: Some(Turn::Chat),
            state: "busy".into(),
            ..Run::default()
        };
        let shown = |run: &Run, width| super::row(run, &Lines::new(), 2, width).0;
        let whole = r#"  CHAT  "Say 'hello' to the parser"  busy"#;
        run.model = Some("m".into());
        assert_eq!(shown(&run, 80), [whole]);
        // A narrow screen wraps it, and no cell is lost.
        let narrow = shown(&run, 24);
        assert!(narrow.len() > 1 && narrow.iter().all(|l| l.chars().count() <= 24));
        let words = |l: &str| l.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(words(&narrow.join(" ")), words(whole));
        // No name, no quotes.
        run.title = None;
        assert_eq!(shown(&run, 80), ["  CHAT  busy"]);
    }

    #[test]
    fn open_claude_run_is_listed() {
        let (runs, _) = fixture();
        let claude = runs.iter().find(|r| r.id == "9").expect("claude run");
        assert_eq!(claude.who, "Claude·claude-opus-5-5·medium");
        assert_eq!(claude.task.as_deref(), Some("T9"));
        assert_eq!(claude.state, "running");
        assert_eq!(claude.elapsed, Some(5 * 60));
    }

    #[test]
    fn watchdog_uses_os_idle_and_recognised_stages() {
        let (runs, _) = fixture();
        let text = text(&runs, &Lines::new());
        assert!(
            text.contains("T8  Codex·model not reported  stalled"),
            "{text}"
        );
        assert!(
            text.contains("T6  Grok·model not reported  finished-unreviewed"),
            "{text}"
        );
    }

    #[test]
    fn ordered_by_start_time() {
        let (runs, _) = fixture();
        let ids: Vec<_> = runs.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["8", "6", "9"]);
    }

    #[test]
    fn lines_come_from_the_worktree_diff() {
        let (runs, home) = fixture();
        // The fixture worktree holds its diff in a file: no git process.
        let read = |p: &Path| std::fs::read(p.join("diff.numstat")).ok();
        assert_eq!(lines(&runs[..1], read)[&home.join("src/wt-codex-T8")], None);
        let lines = lines(&runs[1..], read);
        let one = Change {
            added: 12,
            removed: 3,
            jobs: 1,
        };
        assert_eq!(lines[&home.join("wt-claude-T9")], Some(one));
        assert_eq!(
            row_of(&runs[2], &lines),
            "  T9  running  5m00s\n    lines +12/-3  wt-claude-T9"
        );
        // Nothing read for it: no count, not an empty one.
        assert!(!row_of(&runs[0], &lines).contains("lines"));
        let d = facts(&runs[2], &lines).join("\n");
        // Clipped and masked as shown: the checkout may lie on a long path.
        let tree = home.join("wt-claude-T9").display().to_string();
        assert!(
            d.contains(&format!("Worktree {}", label(&tree, 120))) && d.contains("Lines +12/-3"),
            "{d}"
        );
    }

    #[test]
    fn a_change_two_jobs_share_is_not_each_ones() {
        let (mut runs, home) = fixture();
        let wt = home.join("wt-claude-T9");
        // The same folder, written with a separator at its end.
        runs[0].worktree = None;
        runs[1].worktree = Some(format!("{}/", wt.display()).into());
        let read = |_: &Path| Some(b"4\t2\ta.rs\n".to_vec());
        let lines = lines(&runs, read);
        for run in &runs[1..] {
            let row = row_of(run, &lines);
            assert!(row.contains("lines +4/-2 shared by 2 jobs"), "{row}");
        }
        // Two folders of one repository share its diff.
        let tree = crate::scratch::test_dir("shared");
        for dir in [".git", "a", "b"] {
            std::fs::create_dir_all(tree.join(dir)).unwrap();
        }
        assert_eq!(repository(&tree.join("a")), repository(&tree.join("b")));
        std::fs::remove_dir_all(tree).unwrap();
    }

    #[test]
    fn a_repository_is_read_every_ten_seconds_whoever_works_in_it() {
        let root = crate::scratch::test_dir("diffs");
        for dir in ["one/.git", "one/a", "one/b", "two/.git"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let job = |dir: &str| Run {
            worktree: Some(root.join(dir)),
            ..Run::default()
        };
        let (tell, told) = std::sync::mpsc::channel();
        let (go, gate) = std::sync::mpsc::channel::<()>();
        let mut diffs = Diffs::new(move |dir| {
            tell.send(dir.to_owned()).unwrap();
            gate.recv().unwrap();
            Some(b"1\t2\ta.rs\n".to_vec())
        });
        let wait = Duration::from_secs(20);
        let t0 = Instant::now();
        let both = [job("one/a"), job("one/b")];
        // It is under way: a look goes on without it, and asks no second time.
        assert!(diffs.poll(t0, &both, Duration::ZERO).is_empty());
        assert_eq!(told.recv().unwrap(), root.join("one/a"));
        assert!(
            diffs
                .poll(t0 + Diffs::EVERY * 2, &both, Duration::ZERO)
                .is_empty()
        );
        go.send(()).unwrap();
        let worker = diffs.worker.as_mut().unwrap();
        let begun = Instant::now();
        while !worker.idle() {
            assert!(begun.elapsed() < wait, "no answer");
            worker.answer();
            std::thread::yield_now();
        }
        let one = repository(&root.join("one"));
        let ten = Duration::from_secs(10);
        for later in [Duration::ZERO, ten - Duration::from_millis(1)] {
            let changes = diffs.poll(t0 + later, &both, wait);
            assert_eq!(changes.keys().collect::<Vec<_>>(), [&one]);
        }
        assert!(told.try_recv().is_err(), "within ten seconds");
        // A new one is read at once, and alone; one that left is forgotten.
        go.send(()).unwrap();
        let changes = diffs.poll(t0 + ten / 2, &[job("one/a"), job("two")], wait);
        assert_eq!(changes.len(), 2);
        assert_eq!(told.try_iter().collect::<Vec<_>>(), [root.join("two")]);
        go.send(()).unwrap();
        let changes = diffs.poll(t0 + ten, &both[..1], wait);
        assert_eq!(changes.keys().collect::<Vec<_>>(), [&one]);
        assert_eq!(told.try_iter().collect::<Vec<_>>(), [root.join("one/a")]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn numstat_sums_and_skips_binary() {
        assert_eq!(numstat(b"1\t2\ta.rs\n-\t-\tb.png\n10\t0\tc.rs\n"), (11, 2));
    }
}
