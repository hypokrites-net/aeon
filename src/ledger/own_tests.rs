use super::*;
use crate::ledger::db;
use std::fs;

/// The event shapes of 2026-12-21, frozen, with invented runs: `r1` was
/// started twice under one run ID and landed, `r2` failed, `r3` still runs,
/// `r4` ended with no outcome, `r5` was rejected, `r6` is known only by its
/// landing, T906 landed without a run ID.
const LOG: &str = include_str!("../../tests/fixtures/own-events.jsonl");
const NOON: &str = "2026-12-10T20:00:00Z";

struct Root(PathBuf);
impl Root {
    fn new(name: &str, log: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("aeon-own-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("events.jsonl"), log).unwrap();
        Root(dir)
    }
    fn records(&self, lines: &[Value]) -> &Self {
        let dir = crate::store::ledger_dir(&self.0);
        fs::create_dir_all(&dir).unwrap();
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        fs::write(dir.join("a.jsonl"), text).unwrap();
        self
    }
    fn append(&self, text: &str) {
        let mut all = fs::read_to_string(log(&self.0)).unwrap();
        all.push_str(text);
        fs::write(log(&self.0), all).unwrap();
    }
    fn catch_up(&self) -> usize {
        catch_up(&self.0, Duration::from_secs(30)).unwrap().unwrap()
    }
    fn conn(&self) -> Connection {
        Connection::open(crate::store::ledger_db(&self.0)).unwrap()
    }
    fn list(&self, sql: &str) -> Vec<String> {
        list(&self.conn(), sql)
    }
    fn all(&self) -> Vec<String> {
        all(&self.conn())
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn list(conn: &Connection, sql: &str) -> Vec<String> {
    let mut st = conn.prepare(sql).unwrap();
    let n = st.column_count();
    let mut rows = st.query([]).unwrap();
    let mut out = Vec::new();
    while let Some(row) = rows.next().unwrap() {
        let cells: Vec<String> = (0..n)
            .map(|i| match row.get::<_, Sql>(i).unwrap() {
                Sql::Null => "-".into(),
                Sql::Integer(n) => n.to_string(),
                Sql::Real(n) => n.to_string(),
                Sql::Text(s) => s,
                Sql::Blob(b) => format!("{} bytes", b.len()),
            })
            .collect();
        out.push(cells.join(" "));
    }
    out
}

/// Every row of every table the events write to.
fn all(conn: &Connection) -> Vec<String> {
    let mut out = Vec::new();
    for table in [
        "dispatch",
        "run",
        "output",
        "landing",
        "review",
        "own_run",
        "task_cost",
    ] {
        let rows = list(conn, &format!("SELECT * FROM {table} ORDER BY 1, 2"));
        out.extend(rows.into_iter().map(|r| format!("{table} {r}")));
    }
    out
}

fn event(kind: &str, run: &str, task: &str, time: &str, data: Value) -> String {
    let e = json!({"type": kind, "lmrun": run, "lmtask": task, "lmagent": "Alpha",
        "id": format!("{run}-{time}"), "time": time, "data": data});
    format!("{e}\n")
}
fn status(run: &str, task: &str, time: &str, state: &str, metadata: Value) -> String {
    let state = format!("TASK_STATE_{state}");
    let data = json!({"status": {"state": state}, "metadata": metadata});
    event(a2a::STATUS_TYPE, run, task, time, data)
}
fn merged(run: &str, task: &str, time: &str) -> String {
    event(cdevents::CHANGE_MERGED, run, task, time, json!({}))
}

#[test]
fn a_backfill_gives_each_run_one_row_and_guesses_nothing() {
    let s = Root::new("backfill", LOG);
    assert_eq!(s.catch_up(), LOG.lines().count());
    assert_eq!(
        s.list("SELECT run_id, start, end, exit, duration_s, finish_reason, model, effort FROM run ORDER BY 1"),
        [
            // Both starts count as work (0.5 s and 600 s), the second between
            // them does not.
            "r1 2026-12-10T18:00:00.000Z 2026-12-10T18:10:01.000Z 0 600.5 - alpha-2 high",
            "r2 2026-12-10T18:01:00.000Z 2026-12-10T18:05:00.000Z - 240 - - -",
            "r3 2026-12-10T18:20:00.000Z - - - - - -",
            "r4 2026-12-10T18:21:00.000Z 2026-12-10T18:31:00.000Z 0 600 - - -",
            "r5 2026-12-10T18:22:00.000Z 2026-12-10T18:23:00.000Z 0 60 - - -",
        ]
    );
    assert_eq!(
        s.list("SELECT run_id, task, project, agent, model, sent FROM dispatch ORDER BY 1"),
        [
            "r1 T900 Zeta Alpha alpha-2 2026-12-10T18:00:00.000Z",
            "r2 T901 Xiu Beta - 2026-12-10T18:01:00.000Z",
            "r3 T902 Zeta Alpha - 2026-12-10T18:20:00.000Z",
            "r4 T903 Xiu Beta - 2026-12-10T18:21:00.000Z",
            "r5 T904 Zeta Alpha - 2026-12-10T18:22:00.000Z",
            "r6 T905 Zeta Gamma - -",
            "task:T906 T906 Zeta Gamma - -",
        ]
    );
    assert_eq!(
        s.list("SELECT run_id, status, files, lines_added, lines_deleted, log_path, decided FROM output ORDER BY 1"),
        [
            "r1 landed 2 30 4 C:/work/logs/r1 2026-12-10T19:00:00.000Z",
            "r2 failed - - - /home/u/logs/r2 2026-12-10T18:05:00.000Z",
            "r3 - - - - C:/work/logs/r3 -",
            "r4 exit=0 3 10 2 C:/work/logs/r4 -",
            "r5 rejected - - - C:/work/logs/r5 2026-12-10T19:01:00.000Z",
            "r6 landed - - - - 2026-12-10T19:02:00.000Z",
            "task:T906 landed - - - - 2026-12-10T19:03:00.000Z",
        ]
    );
    assert_eq!(
        s.list("SELECT run_id, seq, ts, verdict, outcome, findings FROM review ORDER BY 1"),
        [
            "r1 0 2026-12-10T19:00:00.000Z - landed -",
            "r5 0 2026-12-10T19:01:00.000Z - rejected -",
            "r6 0 2026-12-10T19:02:00.000Z - landed -",
            "task:T906 0 2026-12-10T19:03:00.000Z - landed -",
        ]
    );
    // The commit and lines a landing event leaves out stay unknown.
    assert_eq!(
        s.list("SELECT run_id, repo, commit_id, ts, lines_added FROM landing ORDER BY 1"),
        [
            "r1 work/zeta - 2026-12-10T19:00:00.000Z -",
            "r6 work/zeta - 2026-12-10T19:02:00.000Z -",
            "task:T906 - - 2026-12-10T19:03:00.000Z -",
        ]
    );
    assert_eq!(
        s.list("SELECT task, runs, failed, unknown_runs, true_usd FROM task_cost ORDER BY 1"),
        [
            "T900 1 0 1 0",
            "T901 1 1 1 0",
            "T902 1 0 1 0",
            "T903 1 0 1 0",
            "T904 1 1 1 0"
        ]
    );
}

#[test]
fn a_second_pass_a_reread_and_a_rebuild_change_nothing() {
    let s = Root::new("twice", LOG);
    s.catch_up();
    let first = s.all();
    assert_eq!(s.catch_up(), 0);
    assert_eq!(s.all(), first);
    // A cursor that was lost reads everything again.
    s.conn().execute("DELETE FROM own_cursor", []).unwrap();
    assert_eq!(s.catch_up(), LOG.lines().count());
    assert_eq!(s.all(), first);
    super::super::cost::build(&s.0).unwrap();
    assert_eq!(s.all(), first);
    assert_eq!(s.catch_up(), 0, "a build leaves the cursor at the end");
    // Runs whose events are gone from the log outlive a rebuild.
    fs::write(log(&s.0), "").unwrap();
    super::super::cost::build(&s.0).unwrap();
    assert_eq!(s.all(), first);
}

#[test]
fn an_interrupted_pass_continues_where_it_was_committed() {
    let whole = Root::new("whole", LOG);
    whole.catch_up();
    let s = Root::new("interrupted", LOG);
    let part = LOG.len() as u64 / 3;
    let mut conn = s.conn();
    {
        let tx = conn.transaction().unwrap();
        migrate(&tx).unwrap();
        step(&tx, &log(&s.0), part).unwrap().unwrap();
        // Killed here: nothing of it was committed.
    }
    assert!(!conn.table_exists(None, "own_run").unwrap());
    let tx = conn.transaction().unwrap();
    migrate(&tx).unwrap();
    let (touched, read) = step(&tx, &log(&s.0), part).unwrap().unwrap();
    super::super::cost::refresh(&tx, &s.0, &touched).unwrap();
    tx.commit().unwrap();
    assert!(read > 0 && read < LOG.lines().count());
    drop(conn);
    // The rest, a line at a time.
    let rest = catch_up_by(&s.0, Duration::ZERO, 1).unwrap().unwrap();
    assert_eq!(read + rest, LOG.lines().count());
    assert_eq!(s.all(), whole.all());
}

#[test]
fn a_half_written_line_waits_and_a_replaced_log_is_read_from_its_start() {
    let line = status("n1", "T1", "2026-12-10T18:00:00Z", "SUBMITTED", json!({}));
    let (head, tail) = line.split_at(line.len() / 2);
    let s = Root::new("torn", &format!("not json\n{head}"));
    assert_eq!(s.catch_up(), 0);
    assert_eq!(s.list("SELECT COUNT(*) FROM run"), ["0"]);
    s.append(tail);
    assert_eq!(s.catch_up(), 1);
    assert_eq!(s.list("SELECT run_id FROM run"), ["n1"]);
    // Another log, longer than the one the cursor is from.
    let other = LOG.to_owned();
    fs::write(log(&s.0), &other).unwrap();
    assert_eq!(s.catch_up(), other.lines().count());
    assert_eq!(s.list("SELECT COUNT(*) FROM run"), ["6"]);
    // And a shorter one.
    fs::write(log(&s.0), merged("n2", "T2", "2026-12-10T21:00:00Z")).unwrap();
    assert_eq!(s.catch_up(), 1);
    assert_eq!(s.list("SELECT COUNT(*) FROM landing"), ["4"]);
}

/// Records of runs the log holds too.
fn imported() -> Vec<Value> {
    vec![
        json!({"event": "start", "run_id": "r1", "ts": "2026-12-10T17:59:59Z", "task": "T900",
            "agent": "Alpha", "model": "alpha-1", "branch": "alpha/T900"}),
        json!({"event": "end", "run_id": "r1", "ts": "2026-12-10T18:10:02Z", "exit": 0,
            "duration_s": 603.0, "tokens": {"in": 1000, "out": 50}, "usd": 0.25}),
        json!({"event": "verdict", "run_id": "r1", "ts": "2026-12-10T18:40:00Z", "verdict": "done"}),
        json!({"event": "outcome", "run_id": "r1", "ts": "2026-12-10T18:59:59Z", "result": "landed",
            "commit": "c900", "landed_added": 28}),
        json!({"event": "start", "run_id": "r4", "ts": "2026-12-10T18:21:00Z", "task": "T903",
            "agent": "Beta"}),
        json!({"event": "outcome", "run_id": "r5", "ts": "2026-12-10T18:50:00Z", "result": "held"}),
        json!({"event": "start", "run_id": "old", "ts": "2026-12-09T18:00:00Z", "task": "T800",
            "agent": "Beta"}),
    ]
}

#[test]
fn a_run_in_both_sources_is_one_row_with_the_records_values() {
    let s = Root::new("both", "");
    s.records(&imported());
    super::super::cost::build(&s.0).unwrap();
    s.append(LOG);
    s.catch_up();
    let check = |s: &Root| {
        assert_eq!(
            s.list("SELECT start, end, duration_s, tokens_in, usd, usd_source, model, effort FROM run WHERE run_id = 'r1'"),
            ["2026-12-10T17:59:59Z 2026-12-10T18:10:02Z 603 1000 0.25 exact alpha-1 high"]
        );
        assert_eq!(
            s.list("SELECT repo, commit_id, ts, lines_added FROM landing WHERE run_id = 'r1'"),
            ["work/zeta c900 2026-12-10T18:59:59Z 28"]
        );
        // One verdict, and the landing the records have is not added again.
        assert_eq!(
            s.list("SELECT verdict FROM review WHERE run_id = 'r1'"),
            ["done"]
        );
        // The records only knew the start.
        assert_eq!(
            s.list("SELECT r.end, o.status, o.files FROM run r JOIN output o USING (run_id) WHERE run_id = 'r4'"),
            ["2026-12-10T18:31:00.000Z exit=0 3"]
        );
        // Held in the records, rejected later by an event.
        assert_eq!(
            s.list("SELECT status, decided FROM output WHERE run_id = 'r5'"),
            ["rejected 2026-12-10T19:01:00.000Z"]
        );
        assert_eq!(s.list("SELECT COUNT(*) FROM run"), ["6"]);
        assert_eq!(
            s.list("SELECT runs, true_usd FROM task_cost WHERE task = 'T900'"),
            ["1 0.25"]
        );
    };
    check(&s);
    let added = s.all();
    super::super::cost::build(&s.0).unwrap();
    check(&s);
    assert_eq!(s.all(), added, "added to or built whole: the same rows");

    // What the reports replay counts each run once as well.
    let records = crate::report::hourly::read_records(&s.0).unwrap();
    let of = |run: &str, event: &str| -> Vec<&Value> {
        records
            .iter()
            .filter(|r| r["run_id"] == run && r["event"] == event)
            .collect()
    };
    for event in ["start", "end", "outcome"] {
        assert_eq!(of("r1", event).len(), 1, "{event}");
    }
    assert_eq!(of("r1", "end")[0]["duration_s"], 603.0);
    assert_eq!(of("r1", "end")[0]["lines_added"], 30, "a gap is filled");
    assert_eq!(of("r1", "outcome")[0]["landed_added"], 28);
    let (ledger, _) = crate::history::storage::read_ledger(&s.0).unwrap();
    assert_eq!(ledger.runs["r1"]["end"]["duration_s"], 603.0);
    assert_eq!(ledger.runs["r1"]["verdict"]["verdict"], "done");
    assert_eq!(ledger.runs["r5"]["outcome"]["result"], "rejected");
}

#[test]
fn an_older_event_or_a_failed_end_does_not_undo_the_records_outcome() {
    let events = [
        status("a", "T1", "2026-12-10T18:00:00Z", "SUBMITTED", json!({})),
        status("a", "T1", "2026-12-10T18:05:00Z", "FAILED", json!({})),
        merged("b", "T2", "2026-12-10T18:00:00Z"),
    ];
    let s = Root::new("older", "");
    s.records(&[
        json!({"event": "outcome", "run_id": "a", "ts": "2026-12-10T18:01:00Z", "result": "landed"}),
        json!({"event": "outcome", "run_id": "b", "ts": "2026-12-10T19:00:00Z", "result": "superseded"}),
    ]);
    super::super::cost::build(&s.0).unwrap();
    s.append(&events.concat());
    s.catch_up();
    assert_eq!(
        s.list("SELECT run_id, status, decided FROM output ORDER BY 1"),
        [
            "a landed 2026-12-10T18:01:00Z",
            "b superseded 2026-12-10T19:00:00Z"
        ]
    );
    assert_eq!(s.list("SELECT run_id FROM landing"), ["a"]);
}

#[test]
fn a_run_started_again_after_a_rejection_is_undecided_and_a_landing_stands() {
    let at = |m: u32| format!("2026-12-10T18:{m:02}:00Z");
    let rejected = event(
        cdevents::CHANGE_ABANDONED,
        "a",
        "T1",
        &at(6),
        json!({"customData": {"liminal.reason": "rejected"}}),
    );
    let s = Root::new(
        "again",
        &[
            status("a", "T1", &at(0), "SUBMITTED", json!({})),
            status("a", "T1", &at(5), "COMPLETED", json!({})),
            rejected,
        ]
        .concat(),
    );
    s.catch_up();
    let shown =
        "SELECT o.status, o.decided, r.end, r.duration_s FROM output o JOIN run r USING (run_id)";
    let was = "rejected 2026-12-10T18:06:00.000Z 2026-12-10T18:05:00.000Z 300";
    assert_eq!(s.list(shown), [was]);
    s.append(&status("a", "T1", &at(10), "SUBMITTED", json!({})));
    s.catch_up();
    assert_eq!(s.list(shown), ["- - - -"]);
    s.append(&status(
        "a",
        "T1",
        &at(12),
        "FAILED",
        json!({"liminal.exit": 3}),
    ));
    s.catch_up();
    let failed = "failed 2026-12-10T18:12:00.000Z 2026-12-10T18:12:00.000Z 420";
    assert_eq!(s.list(shown), [failed]);
    assert_eq!(s.list("SELECT exit FROM run"), ["3"]);
    assert_eq!(
        s.list("SELECT outcome FROM review"),
        ["rejected"],
        "history stays"
    );
    s.append(&merged("a", "T1", &at(20)));
    s.append(&status("a", "T1", &at(30), "SUBMITTED", json!({})));
    s.catch_up();
    assert_eq!(s.list(shown), ["landed 2026-12-10T18:20:00.000Z - -"]);
}

#[test]
fn one_writer_at_a_time() {
    let s = Root::new("writers", LOG);
    let held = lock(&s.0, Duration::ZERO).unwrap().unwrap();
    assert_eq!(catch_up(&s.0, Duration::ZERO), Ok(None));
    assert!(!crate::store::ledger_db(&s.0).exists());
    drop(held);
    // Several Aeons at once: between them they read each event once.
    let read: usize = std::thread::scope(|scope| {
        let all: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| catch_up_by(&s.0, Duration::from_secs(60), 900)))
            .collect();
        all.into_iter()
            .map(|t| t.join().unwrap().unwrap().unwrap())
            .sum()
    });
    assert_eq!(read, LOG.lines().count());
    let one = Root::new("one-writer", LOG);
    one.catch_up();
    assert_eq!(s.all(), one.all());
}

#[test]
fn a_build_waits_for_the_writer() {
    let s = Root::new("build-waits", LOG);
    let held = lock(&s.0, Duration::ZERO).unwrap().unwrap();
    let refused = db::build_after(&s.0, Vec::new(), Duration::ZERO).unwrap_err();
    assert!(refused.contains("another Aeon"), "{refused}");
    assert!(!crate::store::ledger_db(&s.0).exists());
    std::thread::scope(|scope| {
        let build = scope.spawn(|| db::build(&s.0));
        drop(held);
        build.join().unwrap().unwrap();
    });
}

/// The records say a run ended; a start in the log alone does not unsay it.
#[test]
fn a_run_the_events_leave_open_keeps_its_recorded_end() {
    let start = status("a", "T1", "2026-12-10T18:00:00Z", "SUBMITTED", json!({}));
    let s = Root::new("open", &start);
    s.records(&[json!({"event": "end", "run_id": "a", "ts": "2026-12-10T18:05:00Z", "exit": 4})]);
    s.catch_up();
    let shown = "SELECT r.start, r.end, r.exit, o.status FROM run r JOIN output o USING (run_id)";
    let want = "2026-12-10T18:00:00.000Z 2026-12-10T18:05:00Z 4 exit=4";
    assert_eq!(s.list(shown), [want]);
}

/// A records.db of the release before keeps its rows and gains the new ones.
#[test]
fn an_older_database_is_brought_to_the_version_with_its_rows() {
    let s = Root::new("older-db", LOG);
    s.records(&[json!({"event": "start", "run_id": "lost", "ts": "2026-12-01T00:00:00Z"})]);
    let conn = s.conn();
    conn.execute_batch(
        "CREATE TABLE dispatch (run_id TEXT PRIMARY KEY, task TEXT, agent TEXT, model TEXT,
           objective TEXT, branch TEXT, brief TEXT, sent TEXT, queue_wait_s REAL, reason TEXT);
         INSERT INTO dispatch (run_id, task) VALUES ('x', 'T1');
         CREATE TABLE output (run_id TEXT PRIMARY KEY, smf TEXT, status TEXT, files INTEGER,
           lines_added INTEGER, lines_deleted INTEGER, checks TEXT, log_path TEXT);
         INSERT INTO output (run_id, status) VALUES ('x', 'landed');
         CREATE TABLE run (run_id TEXT PRIMARY KEY, start TEXT, end TEXT, exit INTEGER,
           duration_s REAL, tokens_in INTEGER, tokens_out INTEGER, token_source TEXT,
           usd REAL, usd_source TEXT, fix_round INTEGER);
         INSERT INTO run (run_id, usd, usd_source) VALUES ('x', 1.5, 'exact');
         CREATE TABLE src (file TEXT, line INTEGER, PRIMARY KEY (file, line));
         INSERT INTO src VALUES ('a.jsonl', 1);",
    )
    .unwrap();
    drop(conn);
    s.catch_up();
    assert_eq!(s.list("PRAGMA user_version"), [VERSION.to_string()]);
    assert_eq!(
        s.list("SELECT d.task, o.status, r.usd, d.project FROM dispatch d JOIN output o USING (run_id) JOIN run r USING (run_id) WHERE run_id = 'x'"),
        ["T1 landed 1.5 -"]
    );
    assert_eq!(s.list("SELECT COUNT(*) FROM run"), ["6"]);
    s.conn().execute_batch("PRAGMA user_version = 99").unwrap();
    s.append(&merged("n", "T2", "2026-12-10T21:00:00Z"));
    let refused = catch_up(&s.0, Duration::ZERO).unwrap_err();
    assert!(refused.contains("version 99"), "{refused}");
}

/// Records no build has read yet are built in before the events.
#[test]
fn records_without_a_database_are_built_first() {
    let s = Root::new("unbuilt", LOG);
    s.records(&imported());
    s.catch_up();
    assert_eq!(s.list("SELECT COUNT(*) FROM run"), ["6"]);
    assert_eq!(
        s.list("SELECT duration_s FROM run WHERE run_id = 'r1'"),
        ["603"]
    );
    let cost = "SELECT runs, true_usd FROM task_cost WHERE task = 'T900'";
    assert_eq!(s.list(cost), ["1 0.25"], "and priced");
    // A pass that ended between the two: the next one prices.
    db::build(&s.0).unwrap();
    assert!(!s.conn().table_exists(None, "run_task").unwrap());
    assert_eq!(s.catch_up(), 0);
    assert_eq!(s.list(cost), ["1 0.25"]);
}

#[test]
fn a_dispatchers_landing_call_fills_the_landing_and_its_cost() {
    use crate::protocol::{bus::EventLog, dispatch};
    let s = Root::new("call", LOG);
    s.records(&[
        json!({"event": "orch", "run_id": "o", "ts": "2026-12-10T17:00:00Z", "serves": ["T903"],
            "duration_s": 3600.0}),
        json!({"event": "end", "run_id": "ended", "ts": "2026-12-10T17:00:00Z", "exit": 0,
            "task": "T903", "agent": "Beta", "usd": 0.125}),
    ]);
    s.catch_up();
    let mut req = dispatch::EventRequest {
        kind: "change.merged".into(),
        task: "T903::Xiu".into(),
        run: Some("r4".into()),
        ..Default::default()
    };
    req.detail.repo = Some("work/xiu".into());
    req.change("commit", "c903".into());
    for field in dispatch::CHANGE_NUMBERS {
        req.change(field, field.len().into());
    }
    req.cost(0.5).unwrap();
    assert!(req.cost(-1.).is_err() && req.cost(f64::NAN).is_err());
    let sinks =
        || -> Vec<Box<dyn crate::protocol::bus::Sink>> { vec![Box::new(EventLog(log(&s.0)))] };
    let clock =
        || -> crate::protocol::emit::Clock { Box::new(|| "2026-12-10T19:30:00.000Z".into()) };
    dispatch::event(&req, sinks(), clock()).unwrap();
    assert_eq!(s.catch_up(), 1);
    assert_eq!(
        s.list("SELECT * FROM landing WHERE run_id = 'r4'"),
        ["r4 work/xiu c903 2026-12-10T19:30:00.000Z 5 7 10 10 -"]
    );
    assert_eq!(
        s.list("SELECT usd, usd_source FROM run WHERE run_id = 'r4'"),
        ["0.5 exact"]
    );
    let cost = "SELECT runs, run_usd, failed, unknown_runs FROM task_cost WHERE task = 'T903'";
    assert_eq!(s.list(cost), ["2 0.625 0 0"]);
    // Costs added one task at a time are the costs of a whole build.
    let added = s.all();
    super::super::cost::build(&s.0).unwrap();
    assert_eq!(s.all(), added);
    // A landing measured in git keeps what the event does not state.
    s.conn()
        .execute(
            "UPDATE landing SET lines_added = 77, commit_id = 'full' WHERE run_id = 'r1'",
            [],
        )
        .unwrap();
    s.append(&event(
        cdevents::CHANGE_REVIEWED,
        "r1",
        "T900",
        "2026-12-10T19:40:00Z",
        json!({}),
    ));
    s.catch_up();
    assert_eq!(
        s.list("SELECT commit_id, lines_added FROM landing WHERE run_id = 'r1'"),
        ["full 77"]
    );
    assert_eq!(
        s.list("SELECT seq, outcome FROM review WHERE run_id = 'r1'"),
        ["0 landed", "1 reviewed"]
    );
}

#[test]
fn reported_tokens_and_costs_are_added_over_the_starts_of_a_run() {
    let usage = |input: u64, usd: f64, kind: &str| {
        json!({"gen_ai.usage.input_tokens": input, "gen_ai.usage.output_tokens": 10,
            "gen_ai.usage.cache_read.input_tokens": 40, "liminal.cost.usd": usd,
            "liminal.cost.kind": kind, "gen_ai.request.model": "alpha-3"})
    };
    let run = |id: &str, kind: &str| {
        [
            status(id, id, "2026-12-10T18:00:00Z", "SUBMITTED", json!({})),
            status(
                id,
                id,
                "2026-12-10T18:01:00Z",
                "COMPLETED",
                usage(100, 0.25, "exact"),
            ),
            status(id, id, "2026-12-10T18:02:00Z", "SUBMITTED", json!({})),
            status(
                id,
                id,
                "2026-12-10T18:03:00Z",
                "CANCELED",
                usage(200, 0.5, kind),
            ),
        ]
        .concat()
    };
    let s = Root::new("usage", &(run("a", "exact") + &run("b", "plan-share")));
    s.catch_up();
    assert_eq!(
        s.list("SELECT tokens_in, tokens_out, tokens_fresh_in, token_source, usd, finish_reason, exit, model FROM run ORDER BY run_id"),
        ["300 20 220 event 0.75 canceled - alpha-3", "300 20 220 event - canceled - alpha-3"]
    );
    let records = crate::report::hourly::read_records(&s.0).unwrap();
    let spent: Vec<_> = records
        .iter()
        .filter(|r| !r["cost_usd"].is_null())
        .collect();
    assert_eq!(spent.len(), 1, "a cost is money once");
    assert_eq!(spent[0]["cost_usd"], 0.75);
}

/// The live header, the hourly report, history and the tables say the same
/// of one day, before and after the tables were brought up to date.
#[test]
fn every_view_of_a_day_agrees_with_the_tables() {
    let s = Root::new("agree", "");
    let old = json!({"event": "outcome", "run_id": "z", "ts": "2026-12-10T18:30:00Z",
        "result": "landed", "agent": "Alpha", "task": "T777"});
    let dropped = json!({"event": "outcome", "run_id": "y", "ts": "2026-12-10T18:30:00Z",
        "result": "dropped", "agent": "Alpha", "task": "T778"});
    s.records(&[old, dropped]);
    super::super::cost::build(&s.0).unwrap();
    s.append(LOG);
    // The next Pacific and UTC day.
    s.append(&merged("n", "T779", "2026-12-11T18:00:00Z"));
    // The next UTC day, but still the same Pacific one.
    s.append(&merged("late", "T780", "2026-12-11T05:00:00Z"));
    let now: Time = NOON.parse().unwrap();
    let reports = || {
        let records = crate::report::hourly::read_records(&s.0).unwrap();
        let since = "2026-12-10T08:00:00Z".parse().unwrap();
        let w = crate::report::hourly::window(&records, since, since + chrono::Duration::days(1));
        let (ledger, _) = crate::history::storage::read_ledger(&s.0).unwrap();
        let date = now.date_naive();
        let days = crate::history::aggregate(
            &ledger,
            &Default::default(),
            &json!({}),
            &Default::default(),
            date,
            date,
        );
        let sum = |k: &str| {
            days[&date]
                .iter()
                .map(|r| r[k].as_u64().unwrap())
                .sum::<u64>()
        };
        (
            w["landed"].clone(),
            w["failed"].clone(),
            sum("landed_tasks"),
            sum("runs"),
        )
    };
    // r1, r6, T906, z and, in Pacific time, late landed; r2 failed and y was dropped; r1, r2, r4
    // and r5 ended.
    let want = (json!(5), json!(2), 4, 4);
    assert_eq!(reports(), want, "from the log, before the tables have it");
    s.catch_up();
    assert_eq!(reports(), want);
    assert_eq!(day(&s.0, now).unwrap().show(), "landed 5  failed 2");
    let on = "SELECT COUNT(*) FROM landing WHERE ts LIKE '2026-12-10%'";
    assert_eq!(s.list(on), ["4"]);
    // Without tables the header counts the events the same way.
    let events = crate::protocol::bus::read_log(&log(&s.0)).unwrap();
    assert_eq!(day_of(&runs(&events), now).show(), "landed 4  failed 1");
}

#[test]
fn a_header_without_current_tables_or_reports_claims_nothing() {
    let now: Time = NOON.parse().unwrap();
    let s = Root::new("no-tables", LOG);
    assert_eq!(day(&s.0, now), None, "no database");
    drop(s.conn());
    assert_eq!(day(&s.0, now), None, "an empty one");
    let s = Root::new("no-landing", "\n");
    s.catch_up();
    let show = "landed not reported  failed not reported";
    assert_eq!(day(&s.0, now).unwrap().show(), show);
    s.append(&status("a", "T1", NOON, "SUBMITTED", json!({})));
    s.catch_up();
    assert_eq!(
        day(&s.0, now).unwrap().show(),
        "landed not reported  failed 0"
    );
}

#[test]
fn a_missing_log_writes_nothing() {
    let s = Root::new("missing", "");
    fs::remove_file(log(&s.0)).unwrap();
    assert_eq!(s.catch_up(), 0);
    assert_eq!(fs::read_dir(&s.0).unwrap().count(), 0);
    let mut records = Vec::new();
    merge(&mut records, &s.0);
    assert!(records.is_empty());
}

#[test]
fn event_fields_are_read_strictly() {
    assert_eq!(smf_lines("7 +349 -91"), Some((7, 349, 91)));
    for bad in [
        "",
        "3",
        "none",
        "7 349 91",
        "7 +1 -2 more",
        "src/a.rs, src/b.rs",
    ] {
        assert_eq!(smf_lines(bad), None, "{bad}");
    }
    assert_eq!(folder("file:///C:/a/b/x.log").as_deref(), Some("C:/a/b"));
    assert_eq!(folder("file:///home/a/x.log").as_deref(), Some("/home/a"));
    assert_eq!(folder("https://x/y"), None);
    let no_time = json!({"type": a2a::STATUS_TYPE, "lmrun": "r", "time": "soon"});
    assert!(runs(&[no_time]).is_empty());
}

/// Windows gives a packaged app a private copy of records.db while the event
/// log and the records stay shared: each copy fills itself on its own.
#[test]
fn two_databases_beside_one_log_end_with_the_same_rows() {
    let s = Root::new("two-databases", "");
    s.records(&imported());
    // The real file was made from the first record alone, the copy from all.
    let db = crate::store::ledger_db(&s.0);
    let other = s.0.join("private.db");
    let swap = || {
        let aside = s.0.join("aside.db");
        fs::rename(&db, &aside).unwrap();
        fs::rename(&other, &db).unwrap();
        fs::rename(&aside, &other).unwrap();
    };
    db::build(&s.0).unwrap();
    fs::rename(&db, &other).unwrap();
    s.records(&imported()[..1]);
    db::build(&s.0).unwrap();
    s.records(&imported());

    let lines: Vec<&str> = LOG.split_inclusive('\n').collect();
    let (first, second) = lines.split_at(lines.len() / 2);
    s.append(&first.concat());
    s.catch_up(); // builds the records it never read, with the events
    assert_eq!(
        s.list("SELECT COUNT(*) FROM run WHERE run_id = 'old'"),
        ["1"]
    );
    swap();
    s.append(&second.concat());
    // This one saw nothing of the first pass and reads the whole log.
    assert_eq!(s.catch_up(), lines.len());
    let private = s.all();
    swap();
    assert_eq!(s.catch_up(), second.len());
    assert_eq!(s.all(), private);
    assert_eq!(s.list("SELECT COUNT(*) FROM run"), ["6"]);
    swap();
    assert_eq!(s.catch_up(), 0);
}

#[test]
fn a_database_whose_records_are_gone_is_not_built_anew() {
    let s = Root::new("gone", "");
    s.records(&imported());
    super::super::cost::build(&s.0).unwrap();
    let dir = crate::store::ledger_dir(&s.0);
    fs::rename(dir.join("a.jsonl"), dir.join("b.jsonl")).unwrap();
    s.records(&[]);
    fs::remove_file(dir.join("a.jsonl")).unwrap();
    s.append(LOG);
    s.catch_up();
    assert_eq!(
        s.list("SELECT usd, usd_source FROM run WHERE run_id = 'r1'"),
        ["0.25 exact"]
    );
    assert_eq!(s.list("SELECT DISTINCT file FROM src"), ["a.jsonl"]);
}

/// Two writers of the log never tear or lose a line, nor does a reader that
/// follows them.
#[test]
fn events_appended_at_once_all_reach_the_tables() {
    use crate::protocol::bus::{EventLog, Sink};
    let s = Root::new("append", "");
    std::thread::scope(|scope| {
        for writer in ["a", "b"] {
            let path = log(&s.0);
            scope.spawn(move || {
                let mut sink = EventLog(path);
                for n in 0..100 {
                    let id = format!("{writer}{n}");
                    let line = merged(&id, &id, "2026-12-10T18:00:00Z");
                    sink.publish(&serde_json::from_str(&line).unwrap()).unwrap();
                }
            });
        }
        for _ in 0..5 {
            s.catch_up();
        }
    });
    s.catch_up();
    assert_eq!(s.list("SELECT COUNT(*) FROM landing"), ["200"]);
}
