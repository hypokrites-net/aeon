// SPDX-License-Identifier: BSD-3-Clause
//! The instance store: `instances.db` in Aeon's state dir.
//! `agents` and `pairs` keep every agent and model·effort pair the observer
//! recorded, permanently; `live` holds the processes running now and loses
//! a row when its process exits. The observer writes here, from
//! `classify()` over OS process events; `aeon run` never self-reports.
//! `aeon record instance` adds agents known from recorded history.
use crate::Instance;
use rusqlite::{Connection, OptionalExtension, params};
use std::{io, path::Path};

pub const FILE: &str = "instances.db";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS agents(
  name TEXT PRIMARY KEY, client TEXT NOT NULL, host TEXT NOT NULL,
  first_seen TEXT NOT NULL, last_seen TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS pairs(
  agent TEXT NOT NULL, model TEXT NOT NULL, effort TEXT NOT NULL,
  first_seen TEXT NOT NULL, last_seen TEXT NOT NULL, runs INTEGER NOT NULL,
  PRIMARY KEY(agent, model, effort));
CREATE TABLE IF NOT EXISTS live(
  pid INTEGER PRIMARY KEY, start TEXT NOT NULL, agent TEXT NOT NULL,
  model TEXT, effort TEXT, task TEXT, cwd TEXT, evidence TEXT NOT NULL);
";

/// One agent row: name, client, host, first and last seen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRow {
    pub name: String,
    pub client: String,
    pub host: String,
    pub first_seen: String,
    pub last_seen: String,
}

/// One live row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveRow {
    pub pid: u32,
    pub agent: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub task: Option<String>,
    /// When the observer first recorded this process (RFC 3339).
    pub start: String,
    /// The process's working directory from its start event.
    pub cwd: Option<String>,
}

fn sql(e: rusqlite::Error) -> io::Error {
    io::Error::other(e)
}

/// The host an instance runs on, from its classification only: OpenRouter
/// when routed there (a router model or an openrouter.ai connection), a
/// subscription for the native clients, otherwise unknown (never guessed).
pub fn host_of(i: &Instance) -> Option<&'static str> {
    let routed = i.agent == "OpenRouter"
        || i.evidence
            .iter()
            .any(|e| e.starts_with("model ") || e == "net openrouter.ai");
    if routed {
        return Some("openrouter");
    }
    crate::recognition::native_client(&i.client).then_some("subscription")
}

/// One agent (and optional pair) from recorded history; see [`Store::seed`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Seed {
    pub agent: String,
    pub client: String,
    pub host: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub first_seen: String,
    pub last_seen: String,
    pub runs: i64,
}

pub struct Store(Connection);

impl Store {
    /// Open (creating) `dir/instances.db`.
    pub fn open(dir: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(FILE);
        let conn = Connection::open(&path)
            .and_then(|conn| conn.execute_batch(SCHEMA).map(|()| conn))
            .map_err(|e| crate::files::at(&path, sql(e)))?;
        Ok(Self(conn))
    }

    /// Forget every live row but those of these processes. An observer that
    /// starts does it after its first sweep: no other pid from before is known
    /// to still be the same process.
    pub fn keep_live(&self, pids: &[u32]) -> io::Result<()> {
        let pids = crate::canonical::to_string(pids).map_err(io::Error::other)?;
        let gone = "DELETE FROM live WHERE pid NOT IN (SELECT value FROM json_each(?1))";
        self.0.execute(gone, [pids]).map_err(sql)?;
        Ok(())
    }

    /// Record one recognised instance seen at `at`; `cwd` from its start
    /// event. Returns false when its host is unknown (nothing written).
    pub fn record(&mut self, i: &Instance, cwd: Option<&str>, at: &str) -> io::Result<bool> {
        let Some(host) = host_of(i) else {
            return Ok(false);
        };
        if i.agent.is_empty() || i.agent == "?" {
            return Ok(false);
        }
        let evidence = crate::canonical::to_string(&i.evidence).map_err(io::Error::other)?;
        let tx = self.0.transaction().map_err(sql)?;
        let new = tx
            .query_row("SELECT 1 FROM live WHERE pid = ?1", [i.pid], |_| Ok(()))
            .optional()
            .map_err(sql)?
            .is_none();
        tx.execute(
            "INSERT INTO agents VALUES(?1, ?2, ?3, ?4, ?4)
             ON CONFLICT(name) DO UPDATE SET last_seen = ?4",
            params![i.agent, i.client, host, at],
        )
        .map_err(sql)?;
        if let Some(model) = &i.model {
            let effort = i.effort.as_deref().unwrap_or("?");
            tx.execute(
                "INSERT INTO pairs VALUES(?1, ?2, ?3, ?4, ?4, ?5)
                 ON CONFLICT(agent, model, effort)
                 DO UPDATE SET last_seen = ?4, runs = runs + ?5",
                params![i.agent, model, effort, at, i64::from(new)],
            )
            .map_err(sql)?;
        }
        tx.execute(
            "INSERT INTO live VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(pid) DO UPDATE SET agent = ?3, model = ?4, effort = ?5,
             task = ?6, cwd = ?7, evidence = ?8",
            params![i.pid, at, i.agent, i.model, i.effort, i.task, cwd, evidence],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        Ok(true)
    }

    /// Seed an agent (and a model·effort pair) from recorded history, with
    /// no live row: a recorded run counts as an observation.
    /// Widens only: new rows are inserted, first_seen moves only earlier,
    /// last_seen only later, runs only up.
    pub fn seed(&mut self, s: &Seed) -> io::Result<()> {
        let tx = self.0.transaction().map_err(sql)?;
        tx.execute(
            "INSERT INTO agents VALUES(?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(name) DO UPDATE SET
             first_seen = min(first_seen, ?4), last_seen = max(last_seen, ?5)",
            params![s.agent, s.client, s.host, s.first_seen, s.last_seen],
        )
        .map_err(sql)?;
        if let Some(model) = &s.model {
            let effort = s.effort.as_deref().unwrap_or("?");
            tx.execute(
                "INSERT INTO pairs VALUES(?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(agent, model, effort) DO UPDATE SET
                 first_seen = min(first_seen, ?4), last_seen = max(last_seen, ?5),
                 runs = max(runs, ?6)",
                params![s.agent, model, effort, s.first_seen, s.last_seen, s.runs],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)
    }

    /// A process exited: its live row goes; agents and pairs stay.
    pub fn exit(&self, pid: u32) -> io::Result<()> {
        self.0
            .execute("DELETE FROM live WHERE pid = ?1", [pid])
            .map_err(sql)?;
        Ok(())
    }

    pub fn agents(&self) -> io::Result<Vec<AgentRow>> {
        let mut q = self
            .0
            .prepare("SELECT name, client, host, first_seen, last_seen FROM agents ORDER BY name")
            .map_err(sql)?;
        q.query_map([], |r| {
            Ok(AgentRow {
                name: r.get(0)?,
                client: r.get(1)?,
                host: r.get(2)?,
                first_seen: r.get(3)?,
                last_seen: r.get(4)?,
            })
        })
        .and_then(Iterator::collect)
        .map_err(sql)
    }

    /// (model, effort, runs) per pair of `agent`.
    pub fn pairs(&self, agent: &str) -> io::Result<Vec<(String, String, i64)>> {
        let mut q = self
            .0
            .prepare(
                "SELECT model, effort, runs FROM pairs WHERE agent = ?1 ORDER BY model, effort",
            )
            .map_err(sql)?;
        q.query_map([agent], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .and_then(Iterator::collect)
            .map_err(sql)
    }

    pub fn live(&self) -> io::Result<Vec<LiveRow>> {
        let mut q = self
            .0
            .prepare("SELECT pid, agent, model, effort, task, start, cwd FROM live ORDER BY pid")
            .map_err(sql)?;
        q.query_map([], |r| {
            Ok(LiveRow {
                pid: r.get(0)?,
                agent: r.get(1)?,
                model: r.get(2)?,
                effort: r.get(3)?,
                task: r.get(4)?,
                start: r.get(5)?,
                cwd: r.get(6)?,
            })
        })
        .and_then(Iterator::collect)
        .map_err(sql)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> crate::scratch::Scratch {
        crate::scratch::test_dir(&format!("instances-{tag}"))
    }

    fn codex(pid: u32) -> Instance {
        Instance {
            pid,
            agent: "Codex".into(),
            client: "codex".into(),
            model: Some("gpt-6.3-astra".into()),
            effort: Some("high".into()),
            task: Some("T1451".into()),
            evidence: vec![format!("client codex pid {pid}")],
        }
    }

    #[test]
    fn an_instance_seen_once_is_listed_after_restart_with_no_process() {
        let d = dir("restart");
        {
            let mut s = Store::open(&d).unwrap();
            assert!(
                s.record(&codex(7), Some("C:/w"), "2026-12-20T00:00:00Z")
                    .unwrap()
            );
            assert_eq!(s.live().unwrap().len(), 1);
            s.exit(7).unwrap();
            assert!(s.live().unwrap().is_empty());
        }
        let s = Store::open(&d).unwrap();
        s.keep_live(&[]).unwrap();
        let agents = s.agents().unwrap();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].name, "Codex");
        assert_eq!(agents[0].host, "subscription");
        assert_eq!(
            s.pairs("Codex").unwrap(),
            [("gpt-6.3-astra".into(), "high".into(), 1)]
        );
        assert!(s.live().unwrap().is_empty());
    }

    #[test]
    fn a_live_row_stays_while_its_process_is_known() {
        let d = dir("keep");
        let mut s = Store::open(&d).unwrap();
        for pid in [1, 2, 30] {
            s.record(&codex(pid), None, "a").unwrap();
        }
        s.keep_live(&[2, 30, 4]).unwrap();
        let left: Vec<_> = s.live().unwrap().iter().map(|r| r.pid).collect();
        assert_eq!(left, [2, 30]);
    }

    #[test]
    fn runs_count_processes_not_sightings_and_unknown_hosts_are_skipped() {
        let d = dir("runs");
        let mut s = Store::open(&d).unwrap();
        s.record(&codex(1), None, "a").unwrap();
        s.record(&codex(1), None, "b").unwrap();
        s.record(&codex(2), None, "c").unwrap();
        assert_eq!(s.pairs("Codex").unwrap()[0].2, 2);
        assert_eq!(s.agents().unwrap()[0].first_seen, "a");
        assert_eq!(s.agents().unwrap()[0].last_seen, "c");
        let odd = Instance {
            pid: 9,
            agent: "mytool".into(),
            client: "mytool".into(),
            ..Default::default()
        };
        assert!(!s.record(&odd, None, "d").unwrap());
        assert_eq!(s.agents().unwrap().len(), 1);
        let routed = Instance {
            pid: 10,
            agent: "GLM-OR".into(),
            client: "aider".into(),
            evidence: vec!["model z-ai/glm".into()],
            ..Default::default()
        };
        assert_eq!(host_of(&routed), Some("openrouter"));
    }

    #[test]
    fn seeding_widens_and_adds_no_live_row() {
        let d = dir("seed");
        let mut s = Store::open(&d).unwrap();
        let seed = Seed {
            agent: "Gemini-AG".into(),
            client: "agy".into(),
            host: "subscription".into(),
            model: Some("gemini-3.5".into()),
            effort: Some("high".into()),
            first_seen: "2026-12-10T00:00:00Z".into(),
            last_seen: "2026-12-12T00:00:00Z".into(),
            runs: 4,
        };
        s.seed(&seed).unwrap();
        // A narrower or older reading never shrinks what was seeded.
        s.seed(&Seed {
            first_seen: "2026-12-11T00:00:00Z".into(),
            last_seen: "2026-12-11T00:00:00Z".into(),
            runs: 1,
            ..seed.clone()
        })
        .unwrap();
        s.seed(&Seed {
            last_seen: "2026-12-14T00:00:00Z".into(),
            model: None,
            ..seed.clone()
        })
        .unwrap();
        let a = &s.agents().unwrap()[0];
        assert_eq!(
            (a.first_seen.as_str(), a.last_seen.as_str()),
            ("2026-12-10T00:00:00Z", "2026-12-14T00:00:00Z")
        );
        // An older record moves first_seen back and leaves last_seen.
        s.seed(&Seed {
            first_seen: "2026-12-09T00:00:00Z".into(),
            last_seen: "2026-12-09T00:00:00Z".into(),
            ..seed.clone()
        })
        .unwrap();
        let a = &s.agents().unwrap()[0];
        assert_eq!(
            (a.first_seen.as_str(), a.last_seen.as_str()),
            ("2026-12-09T00:00:00Z", "2026-12-14T00:00:00Z")
        );
        assert_eq!(
            s.pairs("Gemini-AG").unwrap(),
            [("gemini-3.5".into(), "high".into(), 4)]
        );
        assert!(s.live().unwrap().is_empty());
    }
}
