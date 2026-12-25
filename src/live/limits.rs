// SPDX-License-Identifier: BSD-3-Clause
//! The plan readings Codex and Grok keep in files of their own, read by the
//! code `aeon quota` uses. `aeon quota` and `aeon run` store them in
//! records.db, but on Windows an Aeon a packaged app started has a private
//! copy of that file, so the view does not rely on it.
use super::worker::Worker;
use crate::sessions::Quota;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

const EVERY: Duration = Duration::from_secs(60);
/// The other agents' readings reach Aeon through its own stores only.
const AGENTS: [&str; 2] = ["Codex", "Grok"];

pub(super) struct Limits {
    worker: Option<Worker<(), Vec<Quota>>>,
    asked: Option<Instant>,
    /// Those read out of turn, by agent.
    given: Vec<Quota>,
}

impl Limits {
    pub fn new() -> Self {
        let home = |name: &&'static str| Some((*name, crate::agents::get(name)?.home().ok()?));
        let homes: Vec<_> = AGENTS.iter().filter_map(home).collect();
        Self {
            worker: Worker::new("aeon-limits", move |()| read(&homes)),
            asked: None,
            given: Vec::new(),
        }
    }

    /// Readings from elsewhere; the newest of all counts.
    pub fn give(&mut self, readings: Vec<Quota>) {
        let new = |q: &Quota| !readings.iter().any(|r| r.agent == q.agent);
        self.given.retain(new);
        self.given.extend(readings);
    }

    fn due(&self, now: Instant) -> bool {
        self.asked.is_none_or(|t| now.duration_since(t) >= EVERY)
    }

    /// The newest readings, asked for again when they are due.
    pub fn poll(&mut self, now: Instant, wait: Duration) -> Vec<Quota> {
        let due = self.due(now);
        let Some(worker) = &mut self.worker else {
            return self.given.clone();
        };
        if due {
            self.asked = Some(now);
            worker.ask((), wait);
        }
        let mut all = worker.answer();
        all.extend(self.given.iter().cloned());
        all
    }
}

/// The readings in this agent's own files now; None where it has none.
pub(super) fn files(agent: &'static str) -> Option<Vec<Quota>> {
    let home = crate::agents::get(agent)?.home().ok()?;
    home.is_dir().then(|| read(&[(agent, home)]))
}

/// An agent whose files cannot be read has no readings.
fn read(homes: &[(&'static str, PathBuf)]) -> Vec<Quota> {
    let of = |(name, home): &(&'static str, PathBuf)| crate::agents::get(name)?.quota(home).ok();
    homes.iter().filter_map(of).flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_new_record_counts_at_once_and_time_after_ten_seconds() {
        let state = crate::scratch::test_dir("limits-again");
        fs::create_dir_all(crate::store::ledger_dir(&state)).unwrap();
        let file = crate::store::records_file(&state);
        let probe = |used: u32| {
            let old = fs::read_to_string(&file).unwrap_or_default();
            let new = serde_json::json!({"event": "probe", "agent": "Codex", "window": "weekly",
                "used_pct": used, "resets_at": "2026-12-26T21:00:00Z",
                "ts": format!("2026-12-22T01:00:{used}Z")});
            fs::write(&file, format!("{old}{new}\n")).unwrap();
        };
        let mut all = crate::store::Readings::default();
        let at = |s: &str| s.parse::<super::super::Time>().unwrap();
        let mut left = |now: &str, local: &[Quota]| {
            let rows = all.at(&state, at(now), local);
            rows["Codex"].balance()
        };
        probe(28);
        assert_eq!(left("2026-12-22T19:00:00Z", &[]), "72%");
        probe(43);
        assert_eq!(left("2026-12-22T19:00:01Z", &[]), "57%");
        let own = Quota {
            agent: "Codex".into(),
            window: "weekly".into(),
            used_pct: 50.,
            resets_at: Some("2026-12-26T21:00:00Z".into()),
            observed_at: "2026-12-22T18:00:00Z".into(),
            source: "session".into(),
            unavailable_since: None,
            probe_failed_at: None,
        };
        assert_eq!(left("2026-12-22T19:00:02Z", &[own]), "50%");
        // The week ends without another record.
        assert_eq!(left("2026-12-26T20:59:59Z", &[]), "57%");
        let over = left("2026-12-26T21:00:09Z", &[]);
        assert!(over.starts_with("unknown"), "{over}");
        fs::remove_dir_all(state).unwrap();
    }

    /// `aeon run` puts what it reads into the tables, too.
    #[test]
    fn a_new_reading_in_the_tables_counts_at_once() {
        let state = crate::scratch::test_dir("limits-tables");
        let path = crate::store::ledger_db(&state);
        let put = |used: f64, minute: u64| {
            let db = rusqlite::Connection::open(&path).unwrap();
            db.execute_batch(crate::ledger::db::SCHEMA).unwrap();
            let at = format!("2026-12-22T18:{minute}:00Z");
            let row = ("Codex", "weekly", at, used, "2026-12-26T21:00:00Z", "test");
            db.execute("INSERT INTO quota VALUES(?,?,?,?,?,?)", row)
                .unwrap();
            db.close().unwrap();
            // Two changes can come within one step of the system's clock.
            let file = fs::File::options().write(true).open(&path).unwrap();
            let time = std::time::UNIX_EPOCH + Duration::from_secs(minute);
            file.set_modified(time).unwrap();
        };
        let mut all = crate::store::Readings::default();
        let mut left = || {
            let now = "2026-12-22T19:00:00Z".parse().unwrap();
            all.at(&state, now, &[])["Codex"].balance()
        };
        put(28., 10);
        assert_eq!(left(), "72%");
        put(43., 20);
        assert_eq!(left(), "57%");
    }

    #[test]
    fn a_newer_reading_in_a_session_file_wins_as_in_quota() {
        let root = crate::scratch::test_dir("limits");
        let (state, codex, grok) = (root.join("state"), root.join("codex"), root.join("grok"));
        let day = codex.join("sessions/2026/12/22");
        for dir in [&crate::store::ledger_dir(&state), &day, &grok.join("logs")] {
            fs::create_dir_all(dir).unwrap();
        }
        // 28% used in the store, 18 hours ago; 43% in the session file. The
        // reset is that of the week, which the file calls `primary`.
        let reset = "2026-12-26T21:58:26Z";
        let at = |s: &str| s.parse::<super::super::Time>().unwrap();
        let old = serde_json::json!({"event": "probe", "agent": "Codex", "window": "weekly",
            "used_pct": 28, "resets_at": reset, "ts": "2026-12-22T01:00:00Z"});
        fs::write(crate::store::records_file(&state), format!("{old}\n")).unwrap();
        let limits = serde_json::json!({"timestamp": "2026-12-22T18:59:30Z", "type": "event_msg",
            "payload": {"type": "token_count", "rate_limits": {"primary":
                {"used_percent": 43, "resets_at": at(reset).timestamp()}}}});
        fs::write(day.join("rollout-a.jsonl"), format!("{limits}\n")).unwrap();
        let billing = serde_json::json!({"ts": "2026-12-22T18:00:00Z",
            "msg": "billing: fetched credits config",
            "ctx": {"config": {"creditUsagePercent": 5, "currentPeriod": {"type": "weekly",
                "start": "2026-12-21T00:00:00Z", "end": "2026-12-28T00:00:00Z"}}}});
        fs::write(grok.join("logs/unified.jsonl"), format!("{billing}\n")).unwrap();

        let now = at("2026-12-22T19:00:00Z");
        let shown = |local: &[Quota]| {
            let rows = crate::store::Readings::default().at(&state, now, local);
            ["Codex", "Grok"].map(|a| rows.get(a).map(|r| (r.balance(), r.note(now))))
        };
        let stale = Some(("72%".into(), Some("read 18h ago".into())));
        assert_eq!(shown(&[]), [stale, None]);
        let local = read(&[("Codex", codex), ("Grok", grok), ("Nobody", root.clone())]);
        let fresh = Some(("57%".to_owned(), None));
        let hour = Some(("95%".into(), Some("read 1h ago".into())));
        assert_eq!(shown(&local), [fresh, hour]);
        // An older file never replaces a newer store.
        let newer = old.to_string().replace("T01:00:00Z", "T18:59:59Z");
        fs::write(crate::store::records_file(&state), newer + "\n").unwrap();
        assert_eq!(shown(&local)[0], Some(("72%".into(), None)));
        // `aeon quota` stores the same readings and shows the same figure.
        fs::write(crate::store::records_file(&state), format!("{old}\n")).unwrap();
        let db = rusqlite::Connection::open(crate::store::ledger_db(&state)).unwrap();
        db.execute_batch(crate::ledger::db::SCHEMA).unwrap();
        for q in &local {
            let row = (
                &q.agent,
                &q.window,
                &q.observed_at,
                q.used_pct,
                &q.resets_at,
            );
            let row = (row.0, row.1, row.2, row.3, row.4, &q.source);
            db.execute("INSERT INTO quota VALUES(?,?,?,?,?,?)", row)
                .unwrap();
        }
        drop(db);
        let quota = crate::ledger::quota::read_at(&state, now);
        let used: Vec<_> = quota.iter().map(|q| (&*q.agent, q.used_pct)).collect();
        assert_eq!(used, [("Codex", 43.), ("Grok", 5.)]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_reading_out_of_turn_stands_beside_those_of_the_minute() {
        let quota = |agent: &str, used_pct| Quota {
            agent: agent.into(),
            window: "weekly".into(),
            used_pct,
            resets_at: None,
            observed_at: "2026-12-22T19:00:00Z".into(),
            source: "test".into(),
            unavailable_since: None,
            probe_failed_at: None,
        };
        let own = quota("Grok", 5.);
        let mut limits = Limits {
            worker: Worker::new("test", move |()| vec![own.clone()]),
            asked: None,
            given: Vec::new(),
        };
        limits.give(vec![quota("Codex", 1.)]);
        limits.give(Vec::new());
        limits.give(vec![quota("Codex", 2.)]);
        let all = limits.poll(Instant::now(), Duration::from_secs(10));
        let all: Vec<_> = all.iter().map(|q| (&*q.agent, q.used_pct)).collect();
        assert_eq!(all, [("Grok", 5.), ("Codex", 2.)]);
    }

    #[test]
    fn the_files_are_read_once_a_minute() {
        let (tell, reads) = std::sync::mpsc::channel();
        let mut limits = Limits {
            worker: Worker::new("test", move |()| {
                tell.send(()).unwrap();
                Vec::new()
            }),
            asked: None,
            given: Vec::new(),
        };
        let t0 = Instant::now();
        for s in [0, 31, 59, 60, 62, 119, 120] {
            limits.poll(t0 + Duration::from_secs(s), Duration::from_secs(10));
        }
        assert_eq!(reads.try_iter().count(), 3);
    }
}
