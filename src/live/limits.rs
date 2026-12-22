// SPDX-License-Identifier: BSD-3-Clause
//! The plan readings Codex and Grok keep in files of their own, read by the
//! code `aeon quota` uses (T1747). `aeon quota` and `aeon run` store them in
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
}

impl Limits {
    pub fn new() -> Self {
        let home = |name: &&'static str| Some((*name, crate::agents::get(name)?.home().ok()?));
        let homes: Vec<_> = AGENTS.iter().filter_map(home).collect();
        Self {
            worker: Worker::new("aeon-limits", move |()| read(&homes)),
            asked: None,
        }
    }

    fn due(&self, now: Instant) -> bool {
        self.asked.is_none_or(|t| now.duration_since(t) >= EVERY)
    }

    /// The newest readings, asked for again when they are due.
    pub fn poll(&mut self, now: Instant, wait: Duration) -> Vec<Quota> {
        let due = self.due(now);
        let Some(worker) = &mut self.worker else {
            return Vec::new();
        };
        if due {
            self.asked = Some(now);
            worker.ask((), wait);
        }
        worker.answer()
    }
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
    fn a_newer_reading_in_a_session_file_wins_as_in_quota() {
        let root = std::env::temp_dir().join(format!("aeon-limits-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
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
            let rows = crate::store::readings_with(&state, now, local);
            ["Codex", "Grok"].map(|a| rows.get(a).map(|r| (r.balance(), r.note(now))))
        };
        let stale = Some(("72%".into(), Some("read 18h ago".into())));
        assert_eq!(shown(&[]), [stale, None]);
        let local = read(&[("Codex", codex), ("Grok", grok), ("Nobody", root.clone())]);
        let fresh = Some(("57%".to_owned(), None));
        assert_eq!(shown(&local), [fresh, Some(("95%".into(), None))]);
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
    fn the_files_are_read_once_a_minute() {
        let (tell, reads) = std::sync::mpsc::channel();
        let mut limits = Limits {
            worker: Worker::new("test", move |()| {
                tell.send(()).unwrap();
                Vec::new()
            }),
            asked: None,
        };
        let t0 = Instant::now();
        for s in [0, 31, 59, 60, 62, 119, 120] {
            limits.poll(t0 + Duration::from_secs(s), Duration::from_secs(10));
        }
        assert_eq!(reads.try_iter().count(), 3);
    }
}
